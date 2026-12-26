//! Git › GitHub Issues. Every request addresses the selected repository and
//! goes through the same project-account-aware gh transport as pull requests.
use crate::backend::Backend;
use crate::ctxpop::{self, Row};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_github::GhApiRequest;
use ide_host::{Host, ops};
use serde_json::{Value, json};

type Remote = (String, String);

/// The states a list shows and their labels.
const STATES: [(&str, &str); 3] = [("open", "Open"), ("closed", "Closed"), ("all", "All")];

/// The filters by person: the name of the button and the qualifier of GitHub's search.
const WHOSE: [(&str, &str); 2] = [("Your issues", "author:@me"), ("Assigned to you", "assignee:@me")];

/// The orders of the list: name, and GitHub's `sort` and `order`.
const SORTS: [(&str, &str, &str); 6] = [
    ("Newest", "created", "desc"),
    ("Oldest", "created", "asc"),
    ("Most commented", "comments", "desc"),
    ("Least commented", "comments", "asc"),
    ("Recently updated", "updated", "desc"),
    ("Least recently updated", "updated", "asc"),
];

/// A filter with a list to choose from.
#[derive(Clone, Copy, PartialEq)]
enum Chip {
    Author,
    Label,
    Assignee,
    Sort,
}

const CHIPS: [(Chip, &str); 4] =
    [(Chip::Author, "Author"), (Chip::Label, "Label"), (Chip::Assignee, "Assignee"), (Chip::Sort, "Sort")];

#[derive(Clone, Default, PartialEq)]
struct Filters {
    author: Option<String>,
    label: Option<String>,
    assignee: Option<String>,
    sort: Option<usize>,
}

impl Filters {
    fn text(&self, chip: Chip) -> Option<&str> {
        match chip {
            Chip::Author => self.author.as_deref(),
            Chip::Label => self.label.as_deref(),
            Chip::Assignee => self.assignee.as_deref(),
            Chip::Sort => self.sort.map(|i| SORTS[i].0),
        }
    }

    /// The qualifiers of GitHub's search.
    fn terms(&self) -> Vec<String> {
        let label = self.label.as_ref().map(|l| format!("label:\"{}\"", l.replace('"', "\\\"")));
        let person = |key: &str, who: &Option<String>| who.as_ref().map(|w| format!("{key}:{w}"));
        [person("author", &self.author), label, person("assignee", &self.assignee)].into_iter().flatten().collect()
    }
}

/// What the filters offer: the labels of the repository and the people issues can be assigned to.
struct Choices {
    labels: Vec<String>,
    people: Vec<String>,
}

/// The entries of an issue's menu.
mod cmd {
    pub const OPEN: usize = 0;
    pub const COPY_URL: usize = 1;
    pub const BRANCH: usize = 2;
}

/// `issue-12-the-title-in-short`, the name New Branch from Issue suggests.
pub fn branch_name(number: u64, title: &str) -> String {
    let mut slug = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.chars().take(48).collect();
    [format!("issue-{number}"), slug.trim_end_matches('-').to_owned()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// The second line of a row: `#12 · created 2026-12-01 10:20, by ann`.
fn info(issue: &Value) -> String {
    let number = issue["number"].as_u64().unwrap_or_default().to_string();
    let created = issue["created_at"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok());
    let by = issue["user"]["login"].as_str().unwrap_or("Deleted user");
    match created {
        None => format!("#{number}"),
        Some(t) => {
            let date = crate::difftab::stamp(t.as_millisecond() as f64);
            crate::locale::messages(
                "#{number} \u{b7} created {date}, by {login}",
                &[("number", &number), ("date", &date), ("login", by)],
            )
        }
    }
}

fn names<'a>(issue: &'a Value, list: &str, key: &str) -> Vec<&'a str> {
    issue[list].as_array().into_iter().flatten().filter_map(|v| v[key].as_str()).collect()
}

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

/// `#12` or `12`: the issue number a search names.
fn issue_number(query: &str) -> Option<u64> {
    query.trim().trim_start_matches('#').parse().ok()
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// GitHub's issue search over the whole repository, in `state` unless that is `all`.
fn search_request(repo: &str, state: &str, query: &str, sort: Option<usize>, page: u32) -> GhApiRequest {
    let state = if state == "all" { String::new() } else { format!(" state:{state}") };
    let q = encode(format!("repo:{repo} is:issue{state} {query}").trim_end());
    let sort = sort.map(|i| format!("&sort={}&order={}", SORTS[i].1, SORTS[i].2)).unwrap_or_default();
    GhApiRequest {
        method: "GET".into(),
        endpoint: format!("search/issues?q={q}{sort}&per_page=100&page={page}"),
        host: Some("github.com".into()),
        body: None,
        paginate: false,
    }
}

/// One page of issues in `state`, or of those matching `query`, from `page` on; returns them and the
/// page to load next, if any.
#[allow(clippy::too_many_arguments)]
async fn issue_page(
    host: &Host,
    w: &str,
    repo: &str,
    state: &str,
    query: Option<&str>,
    sort: Option<usize>,
    mut page: u32,
    cancel: &CancellationToken,
) -> IdeResult<(Vec<Value>, Option<u32>)> {
    if let Some(n) = query.and_then(issue_number) {
        let found = api(host, w, request(repo, &format!("/issues/{n}"), "GET", None)).await;
        let issue = match found {
            Err(e) if e.message.contains("404") => None,
            found => Some(found?).filter(|i| i.get("pull_request").is_none()),
        };
        return Ok((issue.into_iter().collect(), None));
    }
    let mut out = Vec::new();
    for _ in 0..PULL_ONLY_PAGES {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let route = format!("/issues?state={state}&per_page=100&page={page}");
        let found = match query {
            Some(query) => api(host, w, search_request(repo, state, query, sort, page)).await?["items"].take(),
            None => api(host, w, request(repo, &route, "GET", None)).await?,
        };
        let more = append_page(&mut out, found)?;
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
    /// What the list was searched for on GitHub; `None` lists every issue in `state`.
    query: Option<String>,
    /// The qualifier of [`WHOSE`] the list is limited by, or an empty text.
    whose: &'static str,
    filters: Filters,
    /// Loaded when the first of the filters opens; of the selected repository.
    choices: Option<Choices>,
    /// The filter whose list is open, and where.
    choosing: Option<(Chip, Point<Pixels>)>,
    git: Option<Entity<crate::git::Git>>,
    /// The issue whose menu is open, and where.
    menu: Option<(u64, Point<Pixels>)>,
    next: Option<u32>,
    /// Loaded issues that left the list's state since its last page: the later pages moved up as many places.
    shifted: u32,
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
        cx.observe(&search, |this: &mut Issues, search, cx| {
            if this.query.is_some() && search.read(cx).value().trim().is_empty() {
                this.search_github(cx);
            }
            cx.notify()
        })
        .detach();
        cx.subscribe(&search, |this: &mut Issues, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.search_github(cx);
            }
        })
        .detach();
        let mut page = Issues {
            backend,
            remotes: vec![],
            remote: None,
            writable: false,
            triage: false,
            items: vec![],
            state: "open",
            query: None,
            whose: "",
            filters: Filters::default(),
            choices: None,
            choosing: None,
            git: None,
            menu: None,
            next: None,
            shifted: 0,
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

    /// The repository New Branch from Issue works on.
    pub fn set_git(&mut self, git: Entity<crate::git::Git>) {
        self.git = Some(git);
    }

    /// What GitHub is searched for: the text of the field, or a number, and whose issues. `None` lists them all.
    fn search_text(&self) -> Option<String> {
        let text = self.query.as_deref().unwrap_or_default();
        let terms = self.filters.terms();
        let plain = self.whose.is_empty() && terms.is_empty() && self.filters.sort.is_none();
        if plain || issue_number(text).is_some() {
            return self.query.clone();
        }
        let whose = Some(self.whose.to_owned());
        let all: Vec<_> = whose.into_iter().chain(terms).chain([text.to_owned()]).filter(|t| !t.is_empty()).collect();
        Some(all.join(" "))
    }

    /// Opens the list of a filter; the first one asks GitHub for the labels and people of the repository.
    fn choose(&mut self, chip: Chip, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.choosing = Some((chip, at));
        cx.notify();
        let Some(repo) = self.remote.as_ref().map(|r| r.1.clone()).filter(|_| self.choices.is_none()) else { return };
        if chip == Chip::Sort {
            return;
        }
        let (cancel, of) = (self.cancel.clone(), self.remote.clone());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let labels = pages(&host, &w, &repo, "/labels", &cancel).await?;
            let people = pages(&host, &w, &repo, "/assignees", &cancel).await?;
            let named = |all: Vec<Value>, key: &str| -> Vec<String> {
                all.iter().filter_map(|v| v[key].as_str().map(str::to_owned)).collect()
            };
            Ok(Choices { labels: named(labels, "name"), people: named(people, "login") })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.remote != of {
                    return;
                }
                match result {
                    Ok(choices) => this.choices = Some(choices),
                    Err(e) => {
                        this.choosing = None;
                        if e.kind != ide_core::error::ErrorKind::Cancelled {
                            this.error = Some(e.message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What the list of a filter offers. Authors of the loaded issues need not be people issues can be assigned to.
    fn offered(&self, chip: Chip) -> Vec<String> {
        let Some(choices) = &self.choices else { return Vec::new() };
        match chip {
            Chip::Label => choices.labels.clone(),
            Chip::Assignee => choices.people.clone(),
            Chip::Author => {
                let mut all = choices.people.clone();
                all.extend(self.items.iter().filter_map(|i| i["user"]["login"].as_str().map(str::to_owned)));
                all.sort_by_key(|a| a.to_lowercase());
                all.dedup();
                all
            }
            Chip::Sort => Vec::new(),
        }
    }

    /// Takes row `id` of an open filter list; 0 lifts the filter.
    fn set_filter(&mut self, chip: Chip, id: usize, cx: &mut Context<Self>) {
        self.choosing = None;
        cx.notify();
        if self.sending || self.compose.is_some() {
            return;
        }
        let at = id.checked_sub(1);
        let picked = at.and_then(|i| self.offered(chip).get(i).cloned());
        let mut filters = self.filters.clone();
        match chip {
            Chip::Author => filters.author = picked,
            Chip::Label => filters.label = picked,
            Chip::Assignee => filters.assignee = picked,
            Chip::Sort => filters.sort = at.filter(|i| *i < SORTS.len()),
        }
        if filters == self.filters {
            return;
        }
        self.filters = filters;
        let person = match chip {
            Chip::Author => WHOSE[0].1,
            Chip::Assignee => WHOSE[1].1,
            _ => "-",
        };
        if self.whose == person {
            self.whose = "";
        }
        if let Some(remote) = self.remote.clone() {
            self.fetch(remote.1, None, cx);
        }
    }

    fn filter_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (chip, at) = self.choosing?;
        let current = self.filters.text(chip);
        let mut rows: Vec<Row> = match chip {
            Chip::Sort => SORTS
                .iter()
                .enumerate()
                .map(|(i, s)| Row::item(i + 1, s.0).active(self.filters.sort == Some(i)))
                .collect(),
            _ if self.choices.is_none() => vec![Row::item(0, "Loading\u{2026}").when(false)],
            _ => {
                let all = self.offered(chip).into_iter().enumerate();
                all.map(|(i, name)| {
                    let on = current == Some(name.as_str());
                    Row::data(i + 1, name).active(on)
                })
                .collect()
            }
        };
        if current.is_some() {
            rows.splice(0..0, [Row::item(0, "Any"), Row::Sep]);
        } else if rows.is_empty() {
            rows.push(Row::item(0, "Nothing to choose from").when(false));
        }
        let (me, page) = (cx.entity().downgrade(), cx.entity().downgrade());
        let pick = move |id| -> ctxpop::Pick {
            let me = me.clone();
            Box::new(move |_, _, cx| {
                me.update(cx, |t, cx| t.set_filter(chip, id, cx)).ok();
            })
        };
        let close = move |_: &mut Window, cx: &mut App| {
            page.update(cx, |t, cx| {
                t.choosing = None;
                cx.notify();
            })
            .ok();
        };
        Some(ctxpop::menu("issues-filter-menu", at, &rows, pick, close, cx).into_any_element())
    }

    fn show_whose(&mut self, whose: &'static str, cx: &mut Context<Self>) {
        if self.sending || self.compose.is_some() {
            return;
        }
        self.whose = if self.whose == whose { "" } else { whose };
        // "Your issues" and an author, or "Assigned to you" and an assignee, would ask for two people at once.
        match whose == WHOSE[0].1 {
            true => self.filters.author = None,
            false => self.filters.assignee = None,
        }
        if let Some(remote) = self.remote.clone() {
            self.fetch(remote.1, None, cx);
        }
        cx.notify();
    }

    fn url(&self, number: u64) -> Option<String> {
        self.remote.as_ref().map(|r| format!("https://github.com/{}/issues/{number}", r.1))
    }

    fn run(&mut self, id: usize, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        match id {
            cmd::OPEN => {
                if let Some(url) = self.url(number) {
                    cx.open_url(&url);
                }
            }
            cmd::COPY_URL => {
                if let Some(url) = self.url(number) {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                }
            }
            cmd::BRANCH => {
                let Some(git) = self.git.clone() else { return };
                if !self.may_close(window, cx) {
                    return;
                }
                let title = self.items.iter().find(|i| i["number"] == number).and_then(|i| i["title"].as_str());
                let name = branch_name(number, title.unwrap_or_default());
                window.defer(cx, move |window, cx| {
                    window.close_dialog(cx);
                    git.update(cx, |g, cx| g.ask_new_branch_named(None, name, window, cx));
                });
            }
            _ => {}
        }
    }

    fn open_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (number, at) = self.menu?;
        let rows = [
            Row::item(cmd::OPEN, "Open in Browser"),
            Row::item(cmd::COPY_URL, "Copy URL"),
            Row::Sep,
            Row::item(cmd::BRANCH, "New Branch from Issue\u{2026}").when(self.git.is_some()),
        ];
        let (me, page) = (cx.entity().downgrade(), cx.entity().downgrade());
        let pick = move |id| -> ctxpop::Pick {
            let me = me.clone();
            Box::new(move |_, window, cx| {
                me.update(cx, |t, cx| t.run(id, number, window, cx)).ok();
            })
        };
        let close = move |_: &mut Window, cx: &mut App| {
            page.update(cx, |t, cx| {
                t.menu = None;
                cx.notify();
            })
            .ok();
        };
        Some(ctxpop::menu("issue-menu", at, &rows, pick, close, cx).into_any_element())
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
        if self.remote != want {
            // The labels and people are of the other repository.
            self.filters = Filters { sort: self.filters.sort, ..Filters::default() };
        }
        self.choices = None;
        self.choosing = None;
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
            self.shifted = 0;
        }
        let state = self.state;
        let (query, sort) = (self.search_text(), self.filters.sort);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if let Some(n) = number {
                let comments = pages(&host, &w, &repo, &format!("/issues/{n}/comments"), &cancel).await?;
                return Ok((None, comments, None));
            }
            let meta = api(&host, &w, request(&repo, "", "GET", None)).await?;
            let (items, next) = issue_page(&host, &w, &repo, state, query.as_deref(), sort, 1, &cancel).await?;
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
        let (state, query, sort) = (self.state, self.search_text(), self.filters.sort);
        // The first issue not loaded yet moved up by as many places as loaded ones left the list.
        let page = ((page - 1) * 100).saturating_sub(self.shifted) / 100 + 1;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            issue_page(&host, &w, &remote.1, state, query.as_deref(), sort, page, &cancel).await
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
                        this.shifted = 0;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Searches all of the repository's issues on GitHub for the search field's text; an empty field lists them again.
    fn search_github(&mut self, cx: &mut Context<Self>) {
        let query = Some(self.search.read(cx).value().trim().to_owned()).filter(|q| !q.is_empty());
        if self.sending || self.compose.is_some() || query == self.query {
            return;
        }
        self.query = query;
        if let Some(remote) = self.remote.clone() {
            self.fetch(remote.1, None, cx);
        }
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
                                if this.state != "all" && value["state"] != this.state {
                                    this.shifted += 1;
                                }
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
                    .ghost()
                    .selected(Some(r) == self.remote.as_ref())
                    .on_click(cx.listener(move |this, _, _, cx| this.reload(Some(remote.clone()), cx)))
            }))
            .child(div().flex_1().truncate().pl_1().text_color(p.fg_muted).child(repo.clone()))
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
        // GitHub already matched what was searched for; the field filters only what was listed.
        let searched = self.query.as_ref().is_some_and(|q| q.to_lowercase() == needle);
        let needle = if searched { String::new() } else { needle };
        let by_number = self.query.as_deref().and_then(issue_number).is_some();
        let list = div()
            .w(px(326.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().debug_selector(|| "issues-search".into()).child(Input::new(&self.search).small()))
            .when(!needle.is_empty() && !searched, |d| {
                d.child(
                    div()
                        .debug_selector(|| "issues-search-hint".into())
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child("Filtering loaded issues · Enter searches all of them on GitHub"),
                )
            })
            .child(div().flex().gap_1().children(STATES.into_iter().map(|(state, name)| {
                Button::new(state)
                    .debug_selector(move || format!("issues-state-{state}"))
                    .small()
                    .ghost()
                    .selected(self.state == state)
                    .disabled(self.sending || composing)
                    .label(crate::locale::text(name))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_state(state, cx)))
            })))
            .child(div().flex().gap_1().children(WHOSE.into_iter().enumerate().map(|(i, (label, whose))| {
                Button::new(("issues-whose", i))
                    .debug_selector(move || format!("issues-whose-{i}"))
                    .small()
                    .ghost()
                    .selected(self.whose == whose)
                    .disabled(self.sending || composing)
                    .label(crate::locale::text(label))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_whose(whose, cx)))
            })))
            .child(div().flex().flex_wrap().gap_1().children(CHIPS.into_iter().enumerate().map(|(i, (chip, name))| {
                let name = crate::locale::text(name);
                let label = match self.filters.text(chip) {
                    None => name,
                    Some(on) if chip == Chip::Sort => format!("{name}: {}", crate::locale::text(on)).into(),
                    Some(on) => format!("{name}: {on}").into(),
                };
                Button::new(("issues-filter", i))
                    .debug_selector(move || format!("issues-filter-{i}"))
                    .small()
                    .max_w_full()
                    .ghost()
                    .selected(self.filters.text(chip).is_some())
                    .disabled(self.sending || composing || by_number)
                    .when(by_number, |b| b.tooltip("Filters are ignored for #number lookup"))
                    .label(label)
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.choose(chip, e.position(), cx)))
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
                        .child(div().truncate().child(title.to_owned()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .overflow_hidden()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child(div().flex_none().child(info(issue)))
                                .when_some(issue["comments"].as_u64().filter(|c| *c > 0), |d, count| {
                                    let text = match count {
                                        1 => crate::locale::text("1 comment").to_string(),
                                        n => crate::locale::message("{n} comments", "n", &n.to_string()),
                                    };
                                    d.child(format!("\u{b7} {text}"))
                                }),
                        )
                        .when(!names(issue, "labels", "name").is_empty(), |d| {
                            d.child(
                                div().flex().flex_wrap().gap_1().children(
                                    names(issue, "labels", "name")
                                        .into_iter()
                                        .map(|l| super::pulls::badge(l.to_owned(), &p)),
                                ),
                            )
                        })
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                this.menu = Some((n, e.position));
                                cx.notify();
                            }),
                        )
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
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(info(issue)))
                .when(!names(issue, "assignees", "login").is_empty(), |d| {
                    let who = names(issue, "assignees", "login").join(", ");
                    d.child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(crate::locale::message(
                        "Assigned to {names}",
                        "names",
                        &who,
                    )))
                })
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
                        )
                        .child(
                            Button::new("issue-browser")
                                .small()
                                .ghost()
                                .label(crate::locale::text("Open in Browser"))
                                .on_click(cx.listener(move |this, _, window, cx| this.run(cmd::OPEN, n, window, cx))),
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
            detail = detail.child(
                div()
                    .text_color(p.fg_muted)
                    .child(crate::locale::text("Select an issue to read its description and comments")),
            );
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
            .children(self.open_menu(cx))
            .children(self.filter_menu(cx))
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
    fn the_branch_of_an_issue_is_named_after_its_title() {
        assert_eq!(branch_name(12, "Crash: can't open *.rs (macOS)"), "issue-12-crash-can-t-open-rs-macos");
        assert_eq!(branch_name(3, "\u{2026}"), "issue-3");
        assert_eq!(branch_name(4, &"word ".repeat(20)), format!("issue-4-{}wor", "word-".repeat(9)));
    }
    #[test]
    fn a_search_names_an_issue_or_asks_github_across_the_repository() {
        assert_eq!(issue_number("#12"), Some(12));
        assert_eq!(issue_number("12 crash"), None);
        let req = search_request("org/repo", "open", "data loss", None, 2);
        assert_eq!(req.method, "GET");
        assert_eq!(
            req.endpoint,
            "search/issues?q=repo%3Aorg%2Frepo%20is%3Aissue%20state%3Aopen%20data%20loss&per_page=100&page=2"
        );
        assert!(!search_request("org/repo", "all", "x", None, 1).endpoint.contains("state"));
        let sorted = search_request("org/repo", "all", "", Some(3), 1).endpoint;
        assert_eq!(
            sorted,
            "search/issues?q=repo%3Aorg%2Frepo%20is%3Aissue&sort=comments&order=asc&per_page=100&page=1"
        );
    }
    #[test]
    fn the_filters_are_qualifiers_of_the_search() {
        let label = Some("needs \"care\"".to_owned());
        let filters = Filters { author: Some("ann".into()), label, assignee: Some("bob".into()), sort: Some(0) };
        assert_eq!(filters.terms(), ["author:ann", "label:\"needs \\\"care\\\"\"", "assignee:bob"]);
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
