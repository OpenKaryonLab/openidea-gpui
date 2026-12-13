//! Git › GitHub Issues. Every request addresses the selected repository and
//! goes through the same project-account-aware gh transport as pull requests.
use crate::backend::Backend;
use crate::theme;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_github::GhApiRequest;
use ide_host::{Host, ops};
use serde_json::{Value, json};

type Remote = (String, String);

fn repository(url: &str) -> Option<String> {
    let (owner, name) = ide_host::github_auth::parse_github_owner_repo(url)?;
    if [&owner, &name].iter().any(|s| {
        matches!(s.as_str(), "." | "..") || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }) {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

async fn remotes(host: &Host, w: &str) -> IdeResult<Vec<Remote>> {
    let mut all = ops::vcs::commands::vcs_remotes(host, w, None)
        .await?
        .into_iter()
        .filter_map(|r| repository(r.resolved_url.as_deref().unwrap_or(&r.url)).map(|repo| (r.name, repo)))
        .collect::<Vec<_>>();
    all.sort_by_key(|r| r.0 != "origin");
    Ok(all)
}

fn request(repo: &str, path: &str, method: &str, body: Option<Value>) -> GhApiRequest {
    GhApiRequest {
        method: method.into(),
        endpoint: format!("repos/{repo}{path}"),
        host: Some("github.com".into()),
        body: body.map(|v| v.to_string()),
        paginate: false,
    }
}

async fn api(host: &Host, w: &str, request: GhApiRequest) -> IdeResult<Value> {
    let data = ops::github::gh_api(host, w, None, request).await?;
    serde_json::from_str(&data).map_err(|_| IdeError::invalid("Invalid GitHub API response"))
}

fn append_page(out: &mut Vec<Value>, page: Value) -> IdeResult<bool> {
    let Value::Array(items) = page else { return Err(IdeError::invalid("Expected a list from GitHub")) };
    let more = items.len() == 100;
    // Pull requests count towards the server's page size even though we don't display them.
    out.extend(items.into_iter().filter(|i| i.get("pull_request").is_none()));
    Ok(more)
}

async fn pages(host: &Host, w: &str, repo: &str, path: &str, cancel: &CancellationToken) -> IdeResult<Vec<Value>> {
    let mut out = Vec::new();
    for page in 1.. {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let sep = if path.contains('?') { '&' } else { '?' };
        let route = format!("{path}{sep}per_page=100&page={page}");
        if !append_page(&mut out, api(host, w, request(repo, &route, "GET", None)).await?)? {
            break;
        }
    }
    Ok(out)
}

/// How many pages of only pull requests one load skips before it stops and offers more.
const PULL_ONLY_PAGES: u32 = 5;

/// One page of issues in `state`, from `page` on; returns them and the page to load next, if any.
async fn issue_page(
    host: &Host,
    w: &str,
    repo: &str,
    state: &str,
    mut page: u32,
    cancel: &CancellationToken,
) -> IdeResult<(Vec<Value>, Option<u32>)> {
    let mut out = Vec::new();
    for _ in 0..PULL_ONLY_PAGES {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let route = format!("/issues?state={state}&per_page=100&page={page}");
        let more = append_page(&mut out, api(host, w, request(repo, &route, "GET", None)).await?)?;
        page += 1;
        if !more {
            return Ok((out, None));
        }
        if !out.is_empty() {
            break;
        }
    }
    Ok((out, Some(page)))
}

/// Anyone who can read a repository may open issues and comment, unless it is archived or has issues turned off.
fn can_post(meta: &Value) -> bool {
    meta["archived"] != true
        && meta["has_issues"] != false
        && (meta["private"] == false
            || ["pull", "triage", "push", "maintain", "admin"].iter().any(|name| meta["permissions"][*name] == true))
}

/// Closing and reopening issues needs triage access.
fn can_triage(meta: &Value) -> bool {
    can_post(meta) && ["triage", "push", "maintain", "admin"].iter().any(|name| meta["permissions"][*name] == true)
}

fn matches_issue(issue: &Value, state: &str, needle: &str) -> bool {
    (state == "all" || issue["state"] == state)
        && (needle.is_empty()
            || issue["number"].as_u64().is_some_and(|n| n.to_string() == needle.trim_start_matches('#'))
            || ["title", "body"].iter().any(|s| issue[*s].as_str().is_some_and(|v| v.to_lowercase().contains(needle))))
}

#[derive(Clone, Copy)]
enum Write {
    Create,
    Comment(u64),
    State(u64, bool),
}
impl Write {
    fn request(self, repo: &str, title: &str, body: &str) -> GhApiRequest {
        match self {
            Self::Create => request(repo, "/issues", "POST", Some(json!({"title":title,"body":body}))),
            Self::Comment(n) => request(repo, &format!("/issues/{n}/comments"), "POST", Some(json!({"body":body}))),
            Self::State(n, open) => {
                request(repo, &format!("/issues/{n}"), "PATCH", Some(json!({"state":if open{"open"}else{"closed"}})))
            }
        }
    }
}

struct Compose {
    title: Entity<InputState>,
    body: Entity<TextareaState>,
}
pub struct Issues {
    backend: Backend,
    remotes: Vec<Remote>,
    remote: Option<Remote>,
    writable: bool,
    triage: bool,
    items: Vec<Value>,
    state: &'static str,
    next: Option<u32>,
    cancel: CancellationToken,
    selected: Option<u64>,
    comments: Vec<Value>,
    search: Entity<InputState>,
    compose: Option<Compose>,
    seq: u64,
    loading: bool,
    sending: bool,
    error: Option<String>,
}

pub fn open(backend: Backend, window: &mut Window, cx: &mut App) -> Entity<Issues> {
    let page = cx.new(|cx| {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search title, body or #number"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let mut page = Issues {
            backend,
            remotes: vec![],
            remote: None,
            writable: false,
            triage: false,
            items: vec![],
            state: "open",
            next: None,
            cancel: CancellationToken::new(),
            selected: None,
            comments: vec![],
            search,
            compose: None,
            seq: 0,
            loading: false,
            sending: false,
            error: None,
        };
        page.reload(None, cx);
        page
    });
    let content = page.clone();
    window.open_dialog(cx, move |d, _, _| {
        let page = content.clone();
        // Enter in the search or title field reaches the dialog; it must not close it.
        d.title("GitHub Issues")
            .w(px(900.))
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, window, cx| page.update(cx, |p, cx| p.may_close(window, cx)))
            .child(content.clone())
    });
    page
}

impl Drop for Issues {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Issues {
    pub fn busy(&self) -> bool {
        self.loading || self.sending
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn numbers(&self) -> Vec<u64> {
        self.items.iter().filter_map(|item| item["number"].as_u64()).collect()
    }

    pub fn comments(&self) -> &[Value] {
        &self.comments
    }

    pub fn writable(&self) -> bool {
        self.writable
    }

    pub fn can_triage(&self) -> bool {
        self.triage
    }

    pub fn has_more(&self) -> bool {
        self.next.is_some()
    }

    fn has_draft(&self, cx: &App) -> bool {
        self.compose
            .as_ref()
            .is_some_and(|f| !f.title.read(cx).value().trim().is_empty() || !f.body.read(cx).value().trim().is_empty())
    }

    /// Closing the dialog with an unsent issue or comment asks first.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_draft(cx) {
            return true;
        }
        let page = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let page = page.clone();
            alert
                .title("Discard the draft?")
                .description("The issue or comment you are writing has not been sent to GitHub.")
                .ok_text("Discard")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .cancel_text("Keep Editing")
                .on_ok(move |_, window, cx| {
                    page.update(cx, |p, cx| {
                        p.compose = None;
                        cx.notify();
                    });
                    // This alert closes first; then the issues dialog under it.
                    window.defer(cx, |window, cx| window.close_dialog(cx));
                    true
                })
        });
        false
    }

    /// Stops the load in flight; its result is dropped by `seq` as well.
    fn restart(&mut self) -> CancellationToken {
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.seq += 1;
        self.cancel.clone()
    }

    fn reload(&mut self, want: Option<Remote>, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        self.restart();
        let seq = self.seq;
        self.selected = None;
        self.compose = None;
        self.comments.clear();
        self.items.clear();
        self.next = None;
        self.remote = want.clone();
        self.writable = false;
        self.triage = false;
        self.loading = true;
        self.error = None;
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let all = remotes(&host, &w).await?;
            let remote = want
                .filter(|r| all.contains(r))
                .or_else(|| all.first().cloned())
                .ok_or_else(|| IdeError::invalid("No github.com remote in this repository"))?;
            Ok((all, remote))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if seq != this.seq {
                    return;
                }
                match result {
                    Err(e) => {
                        this.loading = false;
                        this.error = Some(e.message);
                        this.remotes.clear();
                        this.remote = None;
                    }
                    Ok((all, remote)) => {
                        this.remotes = all;
                        this.remote = Some(remote.clone());
                        this.fetch(remote.1, None, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fetch(&mut self, repo: String, number: Option<u64>, cx: &mut Context<Self>) {
        let cancel = self.restart();
        let seq = self.seq;
        self.selected = number;
        self.loading = true;
        self.compose = None;
        self.comments.clear();
        self.error = None;
        if number.is_none() {
            self.items.clear();
            self.next = None;
        }
        let state = self.state;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if let Some(n) = number {
                let comments = pages(&host, &w, &repo, &format!("/issues/{n}/comments"), &cancel).await?;
                return Ok((None, comments, None));
            }
            let meta = api(&host, &w, request(&repo, "", "GET", None)).await?;
            let (items, next) = issue_page(&host, &w, &repo, state, 1, &cancel).await?;
            Ok((Some((can_post(&meta), can_triage(&meta))), items, next))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if seq != this.seq {
                    return;
                }
                this.loading = false;
                match result {
                    Err(e) => this.error = Some(e.message),
                    Ok((_, comments, _)) if number.is_some() => this.comments = comments,
                    Ok((access, items, next)) => {
                        (this.writable, this.triage) = access.unwrap_or_default();
                        this.items = items;
                        this.next = next;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Loads the next page of the list on request.
    fn more(&mut self, cx: &mut Context<Self>) {
        let (Some(page), Some(remote)) = (self.next, self.remote.clone()) else { return };
        if self.busy() {
            return;
        }
        let cancel = self.restart();
        let seq = self.seq;
        self.loading = true;
        self.error = None;
        let state = self.state;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            issue_page(&host, &w, &remote.1, state, page, &cancel).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if seq != this.seq {
                    return;
                }
                this.loading = false;
                match result {
                    Err(e) => this.error = Some(e.message),
                    Ok((items, next)) => {
                        // An issue created meanwhile shifts the last one of the previous page onto this one.
                        let seen: std::collections::HashSet<_> =
                            this.items.iter().filter_map(|i| i["number"].as_u64()).collect();
                        this.items.extend(
                            items.into_iter().filter(|i| i["number"].as_u64().is_none_or(|n| !seen.contains(&n))),
                        );
                        this.next = next;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn show_state(&mut self, state: &'static str, cx: &mut Context<Self>) {
        if self.state == state || self.sending || self.compose.is_some() {
            return;
        }
        self.state = state;
        if let Some(remote) = self.remote.clone() {
            self.fetch(remote.1, None, cx);
        }
        cx.notify();
    }

    fn compose(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        if new {
            self.selected = None;
            self.comments.clear();
        }
        self.compose = Some(Compose {
            title: cx.new(|cx| InputState::new(window, cx).placeholder("Issue title")),
            body: cx.new(|cx| {
                TextareaState::new(window, cx).placeholder(if new { "Description" } else { "Write a comment" })
            }),
        });
        cx.notify();
    }

    fn send(&mut self, op: Write, cx: &mut Context<Self>) {
        let allowed = if matches!(op, Write::State(..)) { self.triage } else { self.writable };
        if self.sending || !allowed || self.loading {
            return;
        }
        let Some(remote) = self.remote.clone() else { return };
        let (title, body) = self
            .compose
            .as_ref()
            .map(|f| (f.title.read(cx).value().to_string(), f.body.read(cx).value().to_string()))
            .unwrap_or_default();
        if matches!(op, Write::Create) && title.trim().is_empty()
            || matches!(op, Write::Comment(_)) && body.trim().is_empty()
        {
            self.error = Some("Enter an issue title or comment before sending".into());
            cx.notify();
            return;
        }
        self.sending = true;
        self.error = None;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !remotes(&host, &w).await?.contains(&remote) {
                return Err(IdeError::invalid("Remote changed. Refresh issues before writing."));
            }
            api(&host, &w, op.request(&remote.1, &title, &body)).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.sending = false;
                match result {
                    Err(e) => this.error = Some(format!("GitHub rejected the change. {}", e.message)),
                    Ok(value) => {
                        this.compose = None;
                        match op {
                            Write::Create => {
                                this.selected = value["number"].as_u64();
                                if this.state == "closed" {
                                    // The closed list makes way for the new issue; the open ones load on request.
                                    this.items.clear();
                                    this.next = Some(1);
                                    this.state = "open";
                                }
                                this.items.insert(0, value);
                            }
                            Write::Comment(_) => this.comments.push(value),
                            Write::State(n, _) => {
                                if let Some(old) = this.items.iter_mut().find(|i| i["number"] == n) {
                                    *old = value;
                                }
                            }
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for Issues {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let busy = self.busy();
        let composing = self.compose.is_some();
        let repo = self.remote.as_ref().map(|r| r.1.clone()).unwrap_or_default();
        let top = div()
            .flex()
            .items_center()
            .gap_1()
            .children(self.remotes.iter().enumerate().map(|(i, r)| {
                let remote = r.clone();
                Button::new(("issue-remote", i))
                    .debug_selector(move || format!("issue-remote-{i}"))
                    .small()
                    .label(r.0.clone())
                    .disabled(self.sending || composing)
                    .when(Some(r) == self.remote.as_ref(), |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| this.reload(Some(remote.clone()), cx)))
            }))
            .child(div().flex_1().truncate().child(repo.clone()))
            .child(
                Button::new("issues-refresh")
                    .small()
                    .label("Refresh")
                    .disabled(self.sending || composing)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(this.remote.clone(), cx))),
            )
            .child(
                Button::new("issues-new")
                    .debug_selector(|| "issues-new".into())
                    .small()
                    .primary()
                    .disabled(busy || !self.writable || composing)
                    .label("New issue")
                    .on_click(cx.listener(|this, _, window, cx| this.compose(true, window, cx))),
            );
        let needle = self.search.read(cx).value().trim().to_lowercase();
        let list = div()
            .w(px(326.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(Input::new(&self.search).small())
            .child(div().flex().gap_1().children(["open", "closed", "all"].into_iter().map(|state| {
                Button::new(state)
                    .debug_selector(move || format!("issues-state-{state}"))
                    .small()
                    .when(self.state == state, |b| b.primary())
                    .disabled(self.sending || composing)
                    .label(state)
                    .on_click(cx.listener(move |this, _, _, cx| this.show_state(state, cx)))
            })))
            .child(div().flex_1().min_h_0().id("issues-list").overflow_y_scroll().children(
                self.items.iter().filter(|issue| matches_issue(issue, self.state, &needle)).map(|issue| {
                    let n = issue["number"].as_u64().unwrap_or_default();
                    let repo = repo.clone();
                    let title = issue["title"].as_str().unwrap_or_default();
                    div()
                        .id(("issue-row", n as usize))
                        .debug_selector(move || format!("issue-row-{n}"))
                        .py_1()
                        .px_2()
                        .rounded_md()
                        .hover(|d| d.bg(p.hover))
                        .when(self.selected == Some(n), |d| d.bg(p.selected))
                        .child(format!("#{n}  {title}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.sending && this.compose.is_none() {
                                this.fetch(repo.clone(), Some(n), cx)
                            }
                        }))
                }),
            ))
            .when(self.next.is_some(), |d| {
                d.child(
                    Button::new("issues-more")
                        .debug_selector(|| "issues-more".into())
                        .small()
                        .ghost()
                        .disabled(busy)
                        .label("Load more")
                        .on_click(cx.listener(|this, _, _, cx| this.more(cx))),
                )
            });
        let mut detail = div().flex_1().min_w_0().id("issue-detail").overflow_y_scroll().pl_3();
        if let Some(n) = self.selected
            && let Some(issue) = self.items.iter().find(|v| v["number"] == n)
        {
            let closed = issue["state"] == "closed";
            detail = detail
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("#{n}  {}", issue["title"].as_str().unwrap_or_default())),
                )
                .child(div().my_2().child(issue["body"].as_str().unwrap_or_default().to_owned()))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("issue-state")
                                .debug_selector(|| "issue-state".into())
                                .small()
                                .disabled(busy || !self.triage || self.compose.is_some())
                                .when(!self.triage && self.writable, |b| {
                                    b.tooltip("Closing and reopening issues needs triage access")
                                })
                                .label(if closed { "Reopen" } else { "Close issue" })
                                .on_click(cx.listener(move |this, _, _, cx| this.send(Write::State(n, closed), cx))),
                        )
                        .child(
                            Button::new("issue-comment")
                                .debug_selector(|| "issue-comment".into())
                                .small()
                                .disabled(busy || !self.writable || self.compose.is_some())
                                .label("Comment")
                                .on_click(cx.listener(|this, _, window, cx| this.compose(false, window, cx))),
                        ),
                );
        }
        if let Some(form) = &self.compose {
            let op = self.selected.map(Write::Comment).unwrap_or(Write::Create);
            detail = detail.child(
                div()
                    .my_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(self.selected.is_none(), |d| {
                        d.child(
                            div().debug_selector(|| "issue-title".into()).child(Input::new(&form.title).disabled(busy)),
                        )
                    })
                    .child(
                        div()
                            .debug_selector(|| "issue-body".into())
                            .child(Textarea::new(&form.body).h(px(128.)).disabled(busy)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                Button::new("issue-send")
                                    .debug_selector(|| "issue-send".into())
                                    .small()
                                    .primary()
                                    .disabled(busy)
                                    .label(if self.selected.is_some() { "Post comment" } else { "Create issue" })
                                    .on_click(cx.listener(move |this, _, _, cx| this.send(op, cx))),
                            )
                            .child(
                                Button::new("issue-cancel").small().ghost().disabled(busy).label("Cancel").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.compose = None;
                                        cx.notify()
                                    }),
                                ),
                            ),
                    ),
            );
        } else if self.selected.is_none() && !busy {
            detail = detail.child("Select an issue to read its description and comments");
        }
        detail = detail.children(self.comments.iter().map(|v| {
            div()
                .mt_3()
                .border_t_1()
                .border_color(p.border)
                .pt_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(v["user"]["login"].as_str().unwrap_or("Deleted user").to_owned()),
                )
                .child(div().child(v["body"].as_str().unwrap_or_default().to_owned()))
        }));
        div()
            .h(px(510.))
            .flex()
            .flex_col()
            .gap_2()
            .child(top)
            .when(busy, |d| d.child("Contacting GitHub…"))
            .when(!busy && !self.writable && self.error.is_none(), |d| {
                d.child("Read only · The repository is archived or has issues turned off, or this account cannot open issues there.")
            })
            .when_some(self.error.clone(), |d, e| d.child(div().text_color(p.danger).child(e)))
            .child(div().flex_1().min_h_0().flex().child(list).child(detail))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn pages_exclude_pull_requests_and_search_by_state() {
        let mut items = vec![];
        assert!(append_page(&mut items, Value::Array(vec![json!({"pull_request":{}}); 100])).unwrap());
        assert!(
            !append_page(&mut items, json!([{"number":5,"title":"Crash","body":"Data loss","state":"open"}])).unwrap()
        );
        assert_eq!(items.len(), 1);
        assert!(matches_issue(&items[0], "open", "loss"));
        assert!(!matches_issue(&items[0], "closed", "crash"));
        assert!(matches_issue(&items[0], "all", "#5"));
    }
    #[test]
    fn a_public_repository_takes_issues_and_comments_without_triage_access() {
        let public = json!({"private":false,"permissions":{"push":false}});
        assert!(can_post(&public) && !can_triage(&public));
        assert!(!can_post(&json!({"private":false,"has_issues":false})));
        assert!(!can_post(&json!({"private":false,"archived":true})));
        assert!(!can_post(&json!({"private":true,"permissions":{}})));
        assert!(can_triage(&json!({"private":true,"permissions":{"triage":true}})));
    }
    #[test]
    fn writes_are_repository_scoped_and_send_text_on_stdin() {
        assert!(can_post(&json!({"permissions":{"pull":true}})));
        assert!(!can_triage(&json!({"permissions":{"pull":true}})));
        assert!(can_triage(&json!({"permissions":{"push":true}})));
        assert!(!can_post(&json!({"archived":true,"permissions":{"admin":true}})));
        assert_eq!(repository("git@github.com:org/project.git").as_deref(), Some("org/project"));
        assert!(repository("git@github.com:org/..").is_none());
        for (op, method, path) in [
            (Write::Create, "POST", ""),
            (Write::Comment(4), "POST", "/4/comments"),
            (Write::State(4, false), "PATCH", "/4"),
            (Write::State(4, true), "PATCH", "/4"),
        ] {
            let req = op.request("org/repo", "title", "private");
            assert_eq!(req.endpoint, format!("repos/org/repo/issues{path}"));
            assert_eq!(req.method, method);
            assert!(!ide_github::api_args(&req).unwrap().join(" ").contains("private"));
        }
    }
}
