//! Get from Version Control (the web's `vcs/clone.tsx` and `github/clone/GitHubCloneSource.tsx`): clone a
//! repository into a new folder and open it as the project. A Repository URL source and one source per forge
//! (the account's repositories, with search); the folder follows the URL until it is edited by hand. A failed or
//! cancelled clone leaves no folder behind (`ide_vcs::clone_with`).

use crate::backend::Backend;
use crate::forge::{Account, Forge, RemoteRepo};
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeResult, RequestId};
use ide_host::ops::Channel;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The folder name git picks for `url` (`https://h/o/repo.git` → `repo`, `git@h:o/r` → `r`).
pub fn dir_name(url: &str) -> String {
    let u = url.trim();
    let u = u.split(['?', '#']).next().unwrap_or_default();
    let u = u.trim_end_matches(['/', '\\']);
    let u = u.strip_suffix(".git").or_else(|| u.strip_suffix(".GIT")).unwrap_or(u).trim_end_matches(['/', '\\']);
    let last = u.rsplit(['/', '\\', ':']).find(|s| !s.is_empty()).unwrap_or_default();
    let mut name = String::new();
    for c in last.chars() {
        if c.is_alphanumeric() || c == '_' || c == '.' || c == '-' {
            name.push(c);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    name.trim_start_matches(['.', '-']).to_owned()
}

/// The HTTPS address of an SSH `url` on a hosting service that serves both.
pub fn https_url(url: &str) -> Option<String> {
    let url = url.trim();
    let (host, path) = match url.split_at_checked(6) {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("ssh://") => {
            let (authority, path) = rest.split_once('/')?;
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            (host.split_once(':').map_or(host, |(h, _)| h), path)
        }
        _ => url.split_once('@')?.1.split_once(':')?,
    };
    let (host, path) = (host.to_ascii_lowercase(), path.trim_start_matches('/'));
    let known = ["github.com", "gitlab.com", "bitbucket.org", "codeberg.org"].contains(&host.as_str());
    (known && !path.is_empty()).then(|| format!("https://{host}/{path}"))
}

/// Whether git's `message` says the SSH key it used was refused or cannot see the repository.
pub fn is_ssh_access_error(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    ["repository not found", "permission denied (publickey", "could not read from remote repository"]
        .iter()
        .any(|part| m.contains(part))
}

/// Why the form cannot be submitted, if it cannot.
pub fn clone_problem(url: &str, dir: &str, depth: Option<&str>) -> Option<&'static str> {
    let u = url.trim();
    if u.is_empty() {
        return Some("Enter a repository URL");
    }
    if u.chars().any(char::is_whitespace) {
        return Some("The URL must not contain spaces");
    }
    if u.starts_with('-') {
        return Some("Invalid repository URL");
    }
    if has_credentials(u) {
        return Some("Remove the password or token from the URL; Git asks for it when needed");
    }
    if dir.trim().is_empty() {
        return Some("Choose a directory");
    }
    if !Path::new(dir.trim()).is_absolute() {
        return Some("The directory must be an absolute path");
    }
    if let Some(depth) = depth
        && parse_depth(depth).is_none()
    {
        return Some("Enter a positive number of commits");
    }
    None
}

/// Whether an HTTP(S) URL carries a secret in its user part: a password, or a token used as the user name.
/// Git would see it in its arguments and keep it in the clone's `origin`.
fn has_credentials(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((user, _)) = authority.rsplit_once('@') else { return false };
    const TOKENS: [&str; 7] = ["ghp_", "gho_", "ghu_", "ghs_", "github_pat_", "glpat-", "gloas-"];
    user.contains(':') || TOKENS.iter().any(|t| user.starts_with(t))
}

fn parse_depth(text: &str) -> Option<u32> {
    text.trim().parse::<u32>().ok().filter(|d| *d > 0)
}

/// The folder the clones go to when none was chosen in this run: the parent of the latest project, else home.
struct LastParent(PathBuf);
impl Global for LastParent {}

pub enum CloneEvent {
    /// The repository was cloned into this folder; open it.
    Cloned(PathBuf),
}

impl EventEmitter<CloneEvent> for CloneDialog {}

/// A forge source: its accounts and the repositories of the chosen one.
struct Source {
    forge: Arc<dyn Forge>,
    accounts: Vec<Account>,
    account: usize,
    repos: Vec<RemoteRepo>,
    loading: bool,
    error: Option<String>,
    loaded: bool,
}

pub struct CloneDialog {
    backend: Backend,
    /// 0 is Repository URL, `i + 1` the forge source `i`.
    tab: usize,
    sources: Vec<Source>,
    url: Entity<InputState>,
    dir: Entity<InputState>,
    branch: Entity<InputState>,
    depth: Entity<InputState>,
    search: Entity<InputState>,
    parent: PathBuf,
    /// The directory last derived from the URL; a directory that differs was edited by hand.
    derived: String,
    shallow: bool,
    submodules: bool,
    /// Repository URL names a Subversion repository, checked out instead of cloned.
    subversion: bool,
    request: Option<RequestId>,
    progress: String,
    error: Option<String>,
    /// The SSH address whose clone failed because its key was refused.
    ssh_refused: Option<String>,
    cloned: Option<PathBuf>,
    task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// File › Get from Version Control… and Welcome › Clone Repository: opens the dialog; the caller opens the
/// folder of [`CloneEvent::Cloned`].
pub fn open_clone(
    backend: Backend,
    forges: Vec<Arc<dyn Forge>>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<CloneDialog> {
    let dialog = cx.new(|cx| CloneDialog::new(backend, forges, window, cx));
    let (body, closing) = (dialog.clone(), dialog.clone());
    window.open_dialog(cx, move |d, _, _| {
        let closing = closing.clone();
        d.title(crate::locale::text("Get from Version Control"))
            .w(px(720.))
            .on_close(move |_, _, cx| closing.update(cx, |c, cx| c.cancel(cx)))
            .child(body.clone())
    });
    let focus = dialog.read(cx).url.clone();
    window.defer(cx, move |window, cx| focus.update(cx, |s, cx| s.focus(window, cx)));
    dialog
}

impl CloneDialog {
    pub fn new(backend: Backend, forges: Vec<Arc<dyn Forge>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("https://github.com/user/repository.git"));
        let dir = cx.new(|cx| InputState::new(window, cx));
        let branch = cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Default branch")));
        let depth = cx.new(|cx| InputState::new(window, cx).default_value("1"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Search repositories")));
        let parent = cx.try_global::<LastParent>().map(|p| p.0.clone()).unwrap_or_else(|| {
            let recent = backend.recent.list_live();
            recent
                .first()
                .and_then(|p| p.path.parent().map(Path::to_path_buf))
                .or_else(dirs::home_dir)
                .unwrap_or_default()
        });
        let submodules = backend.host.global_settings.effective().vcs.git.clone_submodules;
        let subscriptions = vec![
            cx.subscribe_in(&url, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let url = input.read(cx).value().to_string();
                    this.follow_url(&url, window, cx);
                }
                InputEvent::PressEnter { .. } => this.start(cx),
                _ => {}
            }),
            cx.subscribe_in(&search, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        let sources = forges
            .into_iter()
            .map(|forge| Source {
                forge,
                accounts: Vec::new(),
                account: 0,
                repos: Vec::new(),
                loading: false,
                error: None,
                loaded: false,
            })
            .collect();
        let mut this = Self {
            backend,
            tab: 0,
            sources,
            url,
            dir,
            branch,
            depth,
            search,
            parent,
            derived: String::new(),
            shallow: false,
            submodules,
            subversion: false,
            request: None,
            progress: String::new(),
            error: None,
            ssh_refused: None,
            cloned: None,
            task: None,
            _subscriptions: subscriptions,
        };
        this.follow_url("", window, cx);
        this
    }

    pub fn running(&self) -> bool {
        self.request.is_some()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn progress(&self) -> &str {
        &self.progress
    }

    /// The folder of the last clone that succeeded.
    pub fn cloned(&self) -> Option<&Path> {
        self.cloned.as_deref()
    }

    pub fn tab(&self) -> usize {
        self.tab
    }

    pub fn dir(&self, cx: &App) -> String {
        self.dir.read(cx).value().to_string()
    }

    pub fn url(&self, cx: &App) -> String {
        self.url.read(cx).value().to_string()
    }

    /// The repositories the forge tab lists after the search filter, with the chosen account's login.
    pub fn listed(&self, cx: &App) -> Vec<RemoteRepo> {
        let Some(source) = self.tab.checked_sub(1).and_then(|i| self.sources.get(i)) else { return Vec::new() };
        let query = self.search.read(cx).value().trim().to_lowercase();
        source
            .repos
            .iter()
            .filter(|r| query.is_empty() || fuzzy(&r.full_name.to_lowercase(), &query))
            .cloned()
            .collect()
    }

    pub fn source_state(&self, i: usize) -> Option<(Vec<String>, usize, bool, Option<String>)> {
        self.sources
            .get(i)
            .map(|s| (s.accounts.iter().map(|a| a.login.clone()).collect(), s.account, s.loading, s.error.clone()))
    }

    pub fn set_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.url.update(cx, |s, cx| s.set_value(url.to_owned(), window, cx));
        self.follow_url(url, window, cx);
    }

    /// Checks out the Subversion folder `url`.
    pub fn check_out(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_subversion(true, window, cx);
        self.set_url(url, window, cx);
    }

    pub fn set_dir(&mut self, dir: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.dir.update(cx, |s, cx| s.set_value(dir.to_owned(), window, cx));
        cx.notify();
    }

    pub fn set_branch(&mut self, branch: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.branch.update(cx, |s, cx| s.set_value(branch.to_owned(), window, cx));
    }

    pub fn set_search(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value(query.to_owned(), window, cx));
        cx.notify();
    }

    /// Shallow clone: `Some(depth)` with the depth text, `None` for the whole history.
    pub fn set_shallow(&mut self, depth: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.shallow = depth.is_some();
        if let Some(depth) = depth {
            self.depth.update(cx, |s, cx| s.set_value(depth.to_owned(), window, cx));
        }
        cx.notify();
    }

    pub fn set_submodules(&mut self, on: bool, cx: &mut Context<Self>) {
        self.submodules = on;
        cx.notify();
    }

    /// Whether the URL is checked out with Subversion; the forges are Git's.
    pub fn is_subversion(&self) -> bool {
        self.subversion && self.tab == 0
    }

    pub fn set_subversion(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.subversion = on;
        let hint = crate::locale::text(if on { "Latest revision" } else { "Default branch" });
        self.branch.update(cx, |s, cx| s.set_placeholder(hint, window, cx));
        let url = self.url(cx);
        self.follow_url(&url, window, cx);
    }

    /// The directory follows the URL until it is edited by hand.
    fn follow_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.dir.read(cx).value().to_string();
        if current.is_empty() || current == self.derived {
            let name = if self.is_subversion() { line_dir_name(url) } else { dir_name(url) };
            let next = if name.is_empty() { self.parent.clone() } else { self.parent.join(name) };
            self.derived = next.to_string_lossy().into_owned();
            let value = self.derived.clone();
            self.dir.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        self.error = None;
        cx.notify();
    }

    pub fn select_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.running() || tab > self.sources.len() {
            return;
        }
        self.tab = tab;
        self.error = None;
        if let Some(i) = tab.checked_sub(1)
            && !self.sources[i].loaded
        {
            self.load_source(i, None, cx);
        }
        let focus = if tab == 0 { self.url.clone() } else { self.search.clone() };
        focus.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Reads the forge's accounts (keeping the chosen one) and that account's repositories.
    pub fn load_source(&mut self, i: usize, account: Option<usize>, cx: &mut Context<Self>) {
        let Some(source) = self.sources.get_mut(i) else { return };
        let forge = source.forge.clone();
        let wanted = account.and_then(|a| source.accounts.get(a)).map(|a| a.login.clone());
        (source.loading, source.loaded, source.error) = (true, true, None);
        let read = self.backend.call(cx, move |_, _| async move {
            ide_host::ops::blocking(move || -> IdeResult<(Vec<Account>, usize, Vec<RemoteRepo>)> {
                let accounts = forge.accounts()?;
                let chosen = wanted
                    .and_then(|w| accounts.iter().position(|a| a.login == w))
                    .or_else(|| accounts.iter().position(|a| a.active))
                    .unwrap_or(0);
                let repos = match accounts.get(chosen) {
                    Some(account) => forge.repositories(account)?,
                    None => Vec::new(),
                };
                Ok((accounts, chosen, repos))
            })
            .await
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let Some(source) = this.sources.get_mut(i) else { return };
                source.loading = false;
                match result {
                    Ok((accounts, chosen, repos)) => {
                        if accounts.is_empty() {
                            source.error = Some(crate::locale::messages(
                                "No {forge} account. {hint}",
                                &[("forge", source.forge.name()), ("hint", source.forge.sign_in_hint())],
                            ));
                        }
                        (source.accounts, source.account, source.repos) = (accounts, chosen, repos);
                    }
                    Err(e) => source.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Picks a repository of the forge tab: its clone URL fills the URL (and the directory, while it follows).
    pub fn pick(&mut self, repo: &RemoteRepo, window: &mut Window, cx: &mut Context<Self>) {
        self.set_url(&repo.clone_url, window, cx);
    }

    /// The account of the forge tab that the clone authenticates as: the one chosen there, when the URL is that
    /// forge's. Git's own credential helper answers otherwise.
    pub fn clone_account(&self, cx: &App) -> Option<(Arc<dyn Forge>, Account)> {
        let source = self.sources.get(self.tab.checked_sub(1)?)?;
        let account = source.accounts.get(source.account)?;
        source.forge.repo_of_remote(self.url(cx).trim())?;
        Some((source.forge.clone(), account.clone()))
    }

    fn problem(&self, cx: &App) -> Option<&'static str> {
        let depth = (self.shallow && !self.is_subversion()).then(|| self.depth.read(cx).value().to_string());
        clone_problem(&self.url(cx), &self.dir(cx), depth.as_deref())
    }

    /// Clones; [`CloneEvent::Cloned`] when done.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let url = self.url(cx).trim().to_owned();
        self.start_from(url, cx);
    }

    /// The address Clone with HTTPS offers after the SSH key could not reach the repository of the URL field.
    pub fn https_retry(&self, cx: &App) -> Option<String> {
        self.ssh_refused.as_ref().filter(|u| **u == self.url(cx).trim()).and_then(|u| https_url(u))
    }

    fn start_from(&mut self, url: String, cx: &mut Context<Self>) {
        if self.running() || self.problem(cx).is_some() {
            return;
        }
        self.ssh_refused = None;
        let asked = url.clone();
        let dest = PathBuf::from(self.dir(cx).trim());
        let branch = self.branch.read(cx).value().trim().to_owned();
        let options = ide_vcs::CloneOptions {
            depth: if self.shallow { parse_depth(&self.depth.read(cx).value()) } else { None },
            branch: (!branch.is_empty()).then_some(branch),
            recurse_submodules: self.submodules,
        };
        if let Some(parent) = dest.parent() {
            cx.set_global(LastParent(parent.to_path_buf()));
        }
        let account = self.clone_account(cx);
        let id = RequestId::next();
        let subversion = self.is_subversion();
        let revision = options.branch.clone();
        let progress = if subversion { "Checking out\u{2026}" } else { "Cloning\u{2026}" };
        (self.request, self.error, self.progress) = (Some(id), None, progress.into());
        let (tx, mut lines) = futures::channel::mpsc::unbounded::<String>();
        let target = dest.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let out = Channel::new(move |line: String| {
                tx.unbounded_send(line).ok();
            });
            if subversion {
                return ide_host::ops::svn::svn_checkout(&host, &w, id, url, target, out, revision, None, None, None)
                    .await;
            }
            let env = match account {
                Some((forge, account)) => ide_host::ops::blocking(move || Ok(forge.git_env(&account))).await?,
                None => Vec::new(),
            };
            ide_host::ops::vcs::commands::vcs_clone_with(&host, id, url, target, options, env, out).await
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(line) = lines.next().await {
                let line = line.trim().to_owned();
                if line.is_empty() {
                    continue;
                }
                this.update(cx, |this, cx| {
                    if this.request == Some(id) {
                        this.progress = line;
                        cx.notify();
                    }
                })
                .ok();
            }
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.request != Some(id) {
                    return;
                }
                (this.request, this.progress) = (None, String::new());
                match result {
                    Ok(()) => {
                        this.cloned = Some(dest.clone());
                        cx.emit(CloneEvent::Cloned(dest));
                    }
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {
                        this.error = Some("Clone cancelled".into())
                    }
                    Err(e) => {
                        this.ssh_refused = is_ssh_access_error(&e.message).then_some(asked);
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Stops a running clone (git is killed and its partial folder removed).
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.request {
            self.backend.host.cancel_request(id);
            self.progress = "Cancelling\u{2026}".into();
            cx.notify();
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::locale::text("Choose").to_string().into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(parent) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| {
                    this.parent = parent;
                    this.derived = String::new();
                    this.set_dir("", window, cx);
                    let url = this.url(cx);
                    this.follow_url(&url, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn render_source(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let source = &self.sources[i];
        let current = self.url(cx);
        let listed = self.listed(cx);
        let busy = self.running();
        let rows: Vec<AnyElement> = listed
            .into_iter()
            .enumerate()
            .map(|(row, repo)| {
                let selected = repo.clone_url == current;
                let pick = repo.clone();
                div()
                    .id(("clone-repo", row))
                    .debug_selector(move || format!("clone-repo-{row}"))
                    .px_2()
                    .py(px(3.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .rounded(metrics::control_radius())
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected && !busy, |d| d.hover(|d| d.bg(p.hover)).cursor_pointer())
                    .child(div().flex_none().text_color(p.fg).child(repo.full_name.clone()))
                    .when(repo.private, |d| {
                        d.child(
                            div()
                                .text_color(p.fg_faint)
                                .text_size(metrics::fs_small())
                                .child(crate::locale::text("private")),
                        )
                    })
                    .children(repo.description.clone().map(|text| {
                        div().flex_1().truncate().text_color(p.fg_muted).text_size(metrics::fs_small()).child(text)
                    }))
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            this.pick(&pick, window, cx);
                            if event.click_count() > 1 {
                                this.start(cx);
                            }
                        }))
                    })
                    .into_any_element()
            })
            .collect();
        let empty = if source.loading {
            Some(crate::locale::message("Reading the {forge} repositories\u{2026}", "forge", source.forge.name()))
        } else if let Some(e) = &source.error {
            Some(crate::locale::text(e).to_string())
        } else if rows.is_empty() {
            Some(crate::locale::text("No repositories").to_string())
        } else {
            None
        };
        let logins: Vec<String> = source.accounts.iter().map(|a| a.login.clone()).collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(logins.len() > 1, |d| {
                d.child(
                    RadioGroup::horizontal(("clone-account", i))
                        .children(
                            logins
                                .iter()
                                .enumerate()
                                .map(|(a, l)| Radio::new(("clone-account-choice", a)).label(l.clone())),
                        )
                        .selected_index(Some(source.account))
                        .disabled(busy || source.loading)
                        .on_click(cx.listener(move |this, a: &usize, _, cx| this.load_source(i, Some(*a), cx))),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.search).small().disabled(busy)))
                    .child(
                        Button::new("clone-source-refresh")
                            .small()
                            .label(crate::locale::text("Refresh"))
                            .disabled(busy || source.loading)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let account = this.sources.get(i).map(|s| s.account);
                                this.load_source(i, account, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id("clone-repos")
                    .h(px(220.))
                    .overflow_y_scroll()
                    .border_1()
                    .border_color(p.border_popup)
                    .rounded(metrics::control_radius())
                    .p_1()
                    .children(empty.map(|text| div().p_2().text_color(p.fg_muted).child(text)))
                    .children(rows),
            )
            .into_any_element()
    }
}

/// The folder for a checkout of `url`: the project's name, not that of its trunk or of the folder of its branches.
fn line_dir_name(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    let project = ["/trunk", "/branches/", "/tags/"].iter().find_map(|line| match line.ends_with('/') {
        true => url.rfind(line).map(|i| &url[..i]),
        false => url.strip_suffix(line),
    });
    dir_name(project.unwrap_or(url))
}

/// Every character of `query` in order in `text`.
fn fuzzy(text: &str, query: &str) -> bool {
    let mut chars = text.chars();
    query.chars().filter(|c| !c.is_whitespace()).all(|q| chars.any(|c| c == q))
}

impl Render for CloneDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let busy = self.running();
        let problem = self.problem(cx);
        let retry = if busy { None } else { self.https_retry(cx) };
        let tabs = std::iter::once(crate::locale::text("Repository URL").to_string())
            .chain(self.sources.iter().map(|s| s.forge.name().to_owned()));
        let sidebar =
            div().w(px(150.)).flex_none().flex().flex_col().gap_1().children(tabs.enumerate().map(|(i, label)| {
                let selected = i == self.tab;
                div()
                    .id(("clone-source", i))
                    .debug_selector(move || format!("clone-source-{i}"))
                    .px_2()
                    .py(px(4.))
                    .rounded(metrics::control_radius())
                    .text_color(if selected { p.fg_strong } else { p.fg })
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected && !busy, |d| d.hover(|d| d.bg(p.hover)).cursor_pointer())
                    .child(label)
                    .when(!busy, |d| d.on_click(cx.listener(move |this, _, window, cx| this.select_tab(i, window, cx))))
            }));
        let label = |text: &'static str| {
            div().w(px(110.)).flex_none().text_color(p.fg_secondary).child(crate::locale::text(text))
        };
        let row = || div().flex().flex_row().items_center().gap_2();
        let subversion = self.is_subversion();
        let system = (self.tab == 0).then(|| {
            row().child(label("Version control:")).child(
                RadioGroup::horizontal("clone-system")
                    .child(Radio::new("clone-git").label("Git"))
                    .child(Radio::new("clone-svn").label("Subversion"))
                    .selected_index(Some(usize::from(subversion)))
                    .disabled(busy)
                    .on_click(cx.listener(|this, i: &usize, window, cx| this.set_subversion(*i == 1, window, cx))),
            )
        });
        let source = match self.tab.checked_sub(1) {
            Some(i) if i < self.sources.len() => self.render_source(i, cx),
            _ => row()
                .child(label("URL:"))
                .child(div().flex_1().child(Input::new(&self.url).small().disabled(busy)))
                .into_any_element(),
        };
        let form = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .children(system)
            .child(source)
            .child(
                row()
                    .child(label("Directory:"))
                    .child(div().flex_1().child(Input::new(&self.dir).small().disabled(busy)))
                    .child(
                        Button::new("clone-browse")
                            .small()
                            .label(crate::locale::text("Browse\u{2026}"))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                    ),
            )
            .child(
                row()
                    .child(label(if subversion { "Revision:" } else { "Branch:" }))
                    .child(div().flex_1().child(Input::new(&self.branch).small().disabled(busy))),
            )
            .children((!subversion).then(|| {
                row()
                    .child(
                        Checkbox::new("clone-shallow")
                            .label(crate::locale::text("Shallow clone with a history truncated to"))
                            .checked(self.shallow)
                            .disabled(busy)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.shallow = *on;
                                cx.notify();
                            })),
                    )
                    .child(div().w(px(64.)).child(Input::new(&self.depth).small().disabled(busy || !self.shallow)))
                    .child(crate::locale::text("commits"))
            }))
            .children((!subversion).then(|| {
                Checkbox::new("clone-submodules")
                    .label(crate::locale::text("Clone submodules"))
                    .checked(self.submodules)
                    .disabled(busy)
                    .on_click(cx.listener(|this, on: &bool, _, cx| this.set_submodules(*on, cx)))
            }))
            .child(
                div()
                    .min_h(px(20.))
                    .text_size(metrics::fs_small())
                    .when(busy, |d| d.text_color(p.fg_muted).truncate().child(crate::locale::text(&self.progress)))
                    .when(!busy, |d| match (&self.error, problem) {
                        (Some(e), _) => d.text_color(p.danger).child(crate::locale::text(e)),
                        (None, Some(problem)) if !self.url(cx).trim().is_empty() => {
                            d.text_color(p.fg_muted).child(crate::locale::text(problem))
                        }
                        _ => d,
                    }),
            )
            .children(retry.map(|url| {
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(crate::locale::text(
                        "The SSH key may belong to another account. HTTPS uses the credentials of your Git credential helper, such as GitHub CLI.",
                    )))
                    .child(
                        Button::new("clone-https")
                            .debug_selector(|| "clone-https".to_owned())
                            .small()
                            .label(crate::locale::text("Clone with HTTPS"))
                            .on_click(cx.listener(move |this, _, _, cx| this.start_from(url.clone(), cx))),
                    )
            }))
            .child(
                row()
                    .justify_end()
                    .child(Button::new("clone-cancel").small().label(crate::locale::text("Cancel")).on_click(
                        cx.listener(|this, _, window, cx| {
                            if this.running() {
                                this.cancel(cx);
                            } else {
                                window.close_dialog(cx);
                            }
                        }),
                    ))
                    .child(
                        Button::new("clone-run")
                            .small()
                            .primary()
                            .label(crate::locale::text(if subversion { "Check Out" } else { "Clone" }))
                            .disabled(busy || problem.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    ),
            );
        div().flex().flex_row().gap_4().child(sidebar).child(form)
    }
}

#[cfg(test)]
mod tests {
    use super::{clone_problem, dir_name, fuzzy, https_url, is_ssh_access_error, line_dir_name};

    #[test]
    fn https_addresses_of_ssh_urls_on_hosting_services() {
        let url = |u| https_url(u);
        assert_eq!(url("git@github.com:12345/repo.git").as_deref(), Some("https://github.com/12345/repo.git"));
        assert_eq!(url("ssh://git@gitlab.com/g/sub/a.git").as_deref(), Some("https://gitlab.com/g/sub/a.git"));
        assert_eq!(url("ssh://git@github.com:22/1/r.git").as_deref(), Some("https://github.com/1/r.git"));
        for other in
            ["https://github.com/o/r.git", "git@git.example.com:o/r.git", "git@github.com/o/r", "git@github.com:"]
        {
            assert_eq!(url(other), None, "{other}");
        }
        assert!(is_ssh_access_error("git@github.com: Permission denied (publickey)."));
        assert!(is_ssh_access_error("ERROR: Repository not found.\nfatal: Could not read from remote repository."));
        assert!(!is_ssh_access_error("fatal: destination path 'x' already exists"));
    }

    #[test]
    fn folder_names_of_urls() {
        assert_eq!(dir_name("https://github.com/o/repo.git"), "repo");
        assert_eq!(dir_name("git@github.com:o/r.git/"), "r");
        assert_eq!(dir_name("https://h/o/my repo?x=1"), "my-repo");
        assert_eq!(dir_name("/srv/git/.hidden.git"), "hidden");
        assert_eq!(dir_name(""), "");
    }

    #[test]
    fn folder_names_of_subversion_urls_are_the_projects() {
        assert_eq!(line_dir_name("https://svn.example.com/tool/trunk/"), "tool");
        assert_eq!(line_dir_name("https://svn.example.com/tool/branches/1.x"), "tool");
        assert_eq!(line_dir_name("svn://example.com/repo/plain"), "plain");
    }

    #[test]
    fn form_problems() {
        let dir = if cfg!(windows) { r"C:\tmp\x" } else { "/tmp/x" };
        assert_eq!(clone_problem(" ", dir, None), Some("Enter a repository URL"));
        assert_eq!(clone_problem("a b", dir, None), Some("The URL must not contain spaces"));
        assert_eq!(clone_problem("--upload-pack=x", dir, None), Some("Invalid repository URL"));
        assert_eq!(clone_problem("u", "rel", None), Some("The directory must be an absolute path"));
        assert_eq!(clone_problem("u", dir, Some("0")), Some("Enter a positive number of commits"));
        assert_eq!(clone_problem("u", dir, Some("3")), None);
        let secret = Some("Remove the password or token from the URL; Git asks for it when needed");
        assert_eq!(clone_problem("https://me:s3cret@example.com/o/r.git", dir, None), secret);
        assert_eq!(clone_problem("https://ghp_abc@github.com/o/r", dir, None), secret);
        assert_eq!(clone_problem("https://me@bitbucket.org/o/r.git", dir, None), None);
        assert_eq!(clone_problem("git@github.com:o/r.git", dir, None), None);
        assert_eq!(clone_problem("https://example.com/o/r?a=b@c", dir, None), None);
        assert!(fuzzy("pecnikas/openidea", "opid"));
        assert!(!fuzzy("me/app", "pa x"));
    }
}
