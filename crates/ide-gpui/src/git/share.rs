//! Git › Share Project on GitHub (the web's `github/share/shareProject.tsx`), through any [`Forge`]: creates the
//! repository on the chosen account or organization, `git init` and an initial commit of the project's files when
//! there is no repository or commit yet, adds the remote and pushes the branch with its upstream set. A name that
//! already exists on the account is refused before anything changes.

use super::Git;
use crate::forge::{Account, Forge, RemoteRepo, Visibility, repo_name_problem, suggested_name};
use crate::prompt::Level;
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{ChangeKind, CommitOptions, RemoteEdit};
use std::path::PathBuf;
use std::rc::Rc;

/// A button of a notification.
type NoticeAction = Rc<dyn Fn(&mut Window, &mut App)>;
use std::sync::{Arc, Mutex};

/// What Share creates and pushes.
#[derive(Clone, Debug)]
pub struct ShareForm {
    pub account: Account,
    /// An organization; `None` for the account itself.
    pub owner: Option<String>,
    pub name: String,
    pub visibility: Visibility,
    pub description: String,
    pub remote: String,
    /// The message of the initial commit, when the branch has no commit yet.
    pub message: String,
    /// The files of the initial commit the user confirmed.
    pub files: Option<Vec<ide_core::IpcPath>>,
    /// The repository an earlier try created, when that try failed after it.
    pub resume: Option<RemoteRepo>,
}

impl ShareForm {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner.as_deref().unwrap_or(&self.account.login), self.name.trim())
    }
}

impl Git {
    /// The remote of the project that is on `forge` already, if any.
    pub fn forge_remote(&self, forge: &dyn Forge) -> Option<&ide_vcs::Remote> {
        self.remotes.iter().find(|r| forge.repo_of_remote(r.resolved_url.as_deref().unwrap_or(&r.url)).is_some())
    }

    /// Creates the repository and pushes the project to it; the repository when done. A failure after the
    /// repository was created returns it too, so the next try can continue from there.
    pub fn share(
        &mut self,
        forge: Arc<dyn Forge>,
        form: ShareForm,
        cx: &mut Context<Self>,
    ) -> Task<Result<RemoteRepo, (IdeError, Option<RemoteRepo>)>> {
        let Some(root) = self.key.clone() else {
            return Task::ready(Err((IdeError::invalid("No project is open"), None)));
        };
        let init = !matches!(self.repo, super::RepoState::Repo) && form.files.is_none();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut created = form.resume.clone();
            let result = share_steps(&host, &w, root, init, forge, &form, &mut created).await;
            Ok(result.map_err(|e| (e, created)))
        });
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(result) => result,
                Err(e) => Err((e, None)),
            };
            this.update(cx, |this, cx| this.refresh(cx)).ok();
            result
        })
    }

    /// Checks the name, creates the local repository when there is none and lists the files the initial commit
    /// would hold (none when the branch has a commit already), without committing anything. A `.git` folder this
    /// call made is recorded in `made`, so a dialog closed meanwhile removes it.
    pub fn share_files(
        &mut self,
        forge: Arc<dyn Forge>,
        form: ShareForm,
        made: Arc<Mutex<MadeRepository>>,
        cx: &mut Context<Self>,
    ) -> Task<IdeResult<Vec<String>>> {
        let Some(root) = self.key.clone() else {
            return Task::ready(Err(IdeError::invalid("No project is open")));
        };
        let init = !matches!(self.repo, super::RepoState::Repo);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            list_files(&host, &w, root, init, forge, &form, &made).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.refresh(cx)).ok();
            result
        })
    }
}

/// The `.git` folder Share made for the list of files, and whether its dialog closed: whichever comes second removes
/// the folder, unless the share went ahead.
#[derive(Default)]
pub struct MadeRepository {
    root: Option<PathBuf>,
    closed: bool,
}

async fn list_files(
    host: &ide_host::Host,
    w: &str,
    root: PathBuf,
    init: bool,
    forge: Arc<dyn Forge>,
    form: &ShareForm,
    made: &Mutex<MadeRepository>,
) -> IdeResult<Vec<String>> {
    if host.remote_link().is_some() {
        return Err(IdeError::unavailable("Sharing is not available for a project on another machine"));
    }
    let full = form.full_name();
    let account = form.account.clone();
    let exists = ide_host::ops::blocking(move || forge.repo_exists(&account, &full)).await?;
    if exists {
        return Err(IdeError::invalid(format!("Repository {} already exists", form.full_name())));
    }
    if init {
        let existed = root.join(".git").exists();
        vcs::vcs_init(host, w, root.clone()).await?;
        if !existed {
            let mut made = made.lock().unwrap_or_else(|e| e.into_inner());
            if made.closed {
                std::fs::remove_dir_all(root.join(".git")).ok();
                return Err(IdeError::new(ide_core::error::ErrorKind::Cancelled, "The Share dialog was closed"));
            }
            made.root = Some(root.clone());
        }
    }
    check_root(host, w, &root).await?;
    let branch = vcs::vcs_branch_info(host, w, None).await?;
    branch.head.ok_or_else(|| IdeError::invalid("Check out a branch first"))?;
    if branch.head_commit.is_some() {
        return Ok(Vec::new());
    }
    let files: Vec<String> = ide_host::ops::vcs::vcs_status(host, w)
        .await?
        .into_iter()
        .filter(|f| f.unstaged == Some(ChangeKind::Untracked) || f.staged == Some(ChangeKind::Added))
        .map(|f| f.path.0.display().to_string())
        .collect();
    if files.is_empty() {
        return Err(IdeError::invalid("The project has no files to commit"));
    }
    Ok(files)
}

async fn check_root(host: &ide_host::Host, w: &str, root: &std::path::Path) -> IdeResult<()> {
    let roots = vcs::vcs_roots(host, w).await?;
    let Some(primary) = roots.first().map(|r| r.root.0.clone()) else { return Ok(()) };
    let same = |a: &std::path::Path, b: &std::path::Path| a == b || a.canonicalize().ok() == b.canonicalize().ok();
    if same(&primary, root) {
        return Ok(());
    }
    Err(IdeError::invalid(format!(
        "The project folder is inside the repository {}. Open that folder to share the whole repository.",
        primary.display()
    )))
}

#[allow(clippy::too_many_arguments)]
async fn share_steps(
    host: &ide_host::Host,
    w: &str,
    root: PathBuf,
    init: bool,
    forge: Arc<dyn Forge>,
    form: &ShareForm,
    created: &mut Option<RemoteRepo>,
) -> IdeResult<RemoteRepo> {
    if created.is_none() {
        let full = form.full_name();
        let (check, account) = (forge.clone(), form.account.clone());
        let exists = ide_host::ops::blocking(move || check.repo_exists(&account, &full)).await?;
        if exists {
            return Err(IdeError::invalid(format!("Repository {} already exists", form.full_name())));
        }
    }
    if init {
        vcs::vcs_init(host, w, root.clone()).await?;
    }
    check_root(host, w, &root).await?;
    let branch = vcs::vcs_branch_info(host, w, None).await?;
    let head = branch.head.clone().ok_or_else(|| IdeError::invalid("Check out a branch first"))?;
    if branch.head_commit.is_none() {
        let Some(confirmed) = form.files.clone().filter(|f| !f.is_empty()) else {
            return Err(IdeError::invalid("Review the files of the initial commit first"));
        };
        let status = ide_host::ops::vcs::vcs_status(host, w).await?;
        let staged = status.iter().filter(|f| f.staged == Some(ChangeKind::Added));
        if staged.clone().any(|f| !confirmed.contains(&f.path)) {
            return Err(IdeError::invalid(
                "The staged files changed since they were listed. Share again to review them.",
            ));
        }
        let stage: Vec<ide_core::IpcPath> = status
            .iter()
            .filter(|f| f.unstaged == Some(ChangeKind::Untracked) && confirmed.contains(&f.path))
            .map(|f| f.path.clone())
            .collect();
        let options = CommitOptions { run_hooks: true, stage, ..Default::default() };
        vcs::vcs_commit(host, w, None, form.message.trim().to_owned(), options, ide_core::RequestId::next()).await?;
    }
    let repo = match created.clone() {
        Some(repo) => repo,
        None => {
            let (create, new) = (forge.clone(), form.clone());
            let repo = ide_host::ops::blocking(move || {
                let repo = crate::forge::NewRepo {
                    owner: new.owner.clone(),
                    name: new.name.trim().to_owned(),
                    visibility: new.visibility,
                    description: new.description.trim().to_owned(),
                };
                create.create_repository(&new.account, &repo)
            })
            .await?;
            *created = Some(repo.clone());
            repo
        }
    };
    let remote = form.remote.trim().to_owned();
    let existing = vcs::vcs_config_get(host, w, None, format!("remote.{remote}.url")).await.ok().flatten();
    match existing {
        None => {
            vcs::vcs_edit_remote(host, w, None, RemoteEdit::Add { name: remote.clone(), url: repo.clone_url.clone() })
                .await?;
        }
        Some(url) if url == repo.clone_url => {}
        Some(url) => {
            return Err(IdeError::invalid(format!(
                "Remote {remote} points to {url}, not to {}. Remove it or pick another remote name.",
                repo.clone_url
            )));
        }
    }
    // The push authenticates as the account the repository was created with, not as whoever git's credential
    // helper answers for.
    host.require_trust(w)?;
    let local = host
        .project(w)?
        .repos()
        .primary()
        .cloned()
        .ok_or_else(|| IdeError::invalid("The project folder is not a Git repository"))?;
    let (forge, account) = (forge.clone(), form.account.clone());
    ide_host::ops::blocking(move || {
        let env = forge.git_env(&account);
        local.push_upstream_with_env(&remote, &head, &env, &ide_core::CancellationToken::new(), &|_| {})
    })
    .await?;
    Ok(repo)
}

/// The Share dialog: account, owner, name, visibility, remote, description and the initial commit's message.
pub struct ShareDialog {
    git: Entity<Git>,
    forge: Arc<dyn Forge>,
    accounts: Vec<Account>,
    account: usize,
    owners: Vec<String>,
    owner: usize,
    visibility: Visibility,
    name: Entity<InputState>,
    remote: Entity<InputState>,
    description: Entity<InputState>,
    message: Entity<InputState>,
    loading: bool,
    sharing: bool,
    error: Option<String>,
    shared: Option<RemoteRepo>,
    files: Option<Vec<String>>,
    made: Arc<Mutex<MadeRepository>>,
    started: bool,
    resume: Option<RemoteRepo>,
    task: Option<Task<()>>,
}

pub enum ShareEvent {
    Shared(RemoteRepo),
}

impl EventEmitter<ShareEvent> for ShareDialog {}

/// Git › Share Project on <forge>: a notice when the project is there already, else the dialog.
pub fn open_share(
    git: Entity<Git>,
    forge: Arc<dyn Forge>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<ShareDialog>> {
    if let Some(remote) = git.read(cx).forge_remote(forge.as_ref()) {
        let text = format!("The project is already on {}: remote {} ({})", forge.name(), remote.name, remote.url);
        if let Ok(overlay) = git.read(cx).workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.notify(Level::Info, text, cx));
        }
        return None;
    }
    let dialog = cx.new(|cx| ShareDialog::new(git, forge.clone(), window, cx));
    let body = dialog.clone();
    let title = format!("Share Project on {}", forge.name());
    window.open_dialog(cx, move |d, _, _| d.title(title.clone()).w(px(520.)).child(body.clone()));
    let focus = dialog.read(cx).name.clone();
    window.defer(cx, move |window, cx| focus.update(cx, |s, cx| s.focus(window, cx)));
    let notify = dialog.clone();
    cx.subscribe(&notify, |dialog, event: &ShareEvent, cx| {
        let ShareEvent::Shared(repo) = event;
        let git = dialog.read(cx).git.clone();
        let name = dialog.read(cx).forge.name();
        let url = repo.web_url.clone();
        let open: NoticeAction = Rc::new(move |_, cx| cx.open_url(&url));
        let text = format!("Shared the project on {name}: {}", repo.web_url);
        if let Ok(overlay) = git.read(cx).workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("Open in Browser", open)], cx));
        }
    })
    .detach();
    Some(dialog)
}

impl ShareDialog {
    pub fn new(git: Entity<Git>, forge: Arc<dyn Forge>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let folder = git
            .read(cx)
            .key
            .as_deref()
            .and_then(|r| r.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let has_origin = git.read(cx).remotes.iter().any(|r| r.name == "origin");
        let remote_name = if has_origin { forge.id() } else { "origin" };
        let name = suggested_name(&folder);
        let name = cx
            .new(|cx| InputState::new(window, cx).default_value(if name.is_empty() { "project".into() } else { name }));
        let remote = cx.new(|cx| InputState::new(window, cx).default_value(remote_name));
        let description = cx.new(|cx| InputState::new(window, cx));
        let message = cx.new(|cx| InputState::new(window, cx).default_value("Initial commit"));
        let mut this = Self {
            git,
            forge,
            accounts: Vec::new(),
            account: 0,
            owners: Vec::new(),
            owner: 0,
            visibility: Visibility::Private,
            name,
            remote,
            description,
            message,
            loading: false,
            sharing: false,
            error: None,
            shared: None,
            files: None,
            made: Arc::default(),
            started: false,
            resume: None,
            task: None,
        };
        this.load(None, cx);
        this
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn sharing(&self) -> bool {
        self.sharing
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn shared(&self) -> Option<&RemoteRepo> {
        self.shared.as_ref()
    }

    pub fn files(&self) -> Option<&[String]> {
        self.files.as_deref()
    }

    pub fn resuming(&self) -> bool {
        self.resume.is_some()
    }

    pub fn owners(&self) -> &[String] {
        &self.owners
    }

    pub fn accounts(&self) -> Vec<String> {
        self.accounts.iter().map(|a| a.login.clone()).collect()
    }

    /// Reads the accounts (the active one first chosen) and the owners of the chosen account.
    pub fn load(&mut self, account: Option<usize>, cx: &mut Context<Self>) {
        let forge = self.forge.clone();
        let wanted = account.and_then(|a| self.accounts.get(a)).map(|a| a.login.clone());
        self.loading = true;
        let read = cx.background_spawn(async move {
            let accounts = forge.accounts()?;
            let chosen = wanted
                .and_then(|w| accounts.iter().position(|a| a.login == w))
                .or_else(|| accounts.iter().position(|a| a.active))
                .unwrap_or(0);
            let owners = match accounts.get(chosen) {
                Some(a) => forge.owners(a)?,
                None => Vec::new(),
            };
            IdeResult::Ok((accounts, chosen, owners))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((accounts, chosen, owners)) => {
                        this.error = accounts
                            .is_empty()
                            .then(|| format!("No {} account. {}", this.forge.name(), this.forge.sign_in_hint()));
                        (this.accounts, this.account, this.owners, this.owner) = (accounts, chosen, owners, 0);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn set_owner(&mut self, owner: usize, cx: &mut Context<Self>) {
        self.owner = owner.min(self.owners.len().saturating_sub(1));
        cx.notify();
    }

    pub fn set_visibility(&mut self, visibility: Visibility, cx: &mut Context<Self>) {
        self.visibility = visibility;
        cx.notify();
    }

    pub fn set_fields(&mut self, name: &str, description: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
        self.description.update(cx, |s, cx| s.set_value(description.to_owned(), window, cx));
        self.error = None;
        cx.notify();
    }

    fn problem(&self, cx: &App) -> Option<String> {
        if let Some(p) = repo_name_problem(&self.name.read(cx).value()) {
            return Some(p.into());
        }
        let existing: Vec<String> = self.git.read(cx).remotes.iter().map(|r| r.name.clone()).collect();
        let existing: &[String] = if self.resume.is_some() { &[] } else { &existing };
        if let Some(p) = super::remote_problem(&self.remote.read(cx).value(), existing) {
            return Some(p);
        }
        if self.accounts.is_empty() {
            return Some(format!("Sign in to {} first", self.forge.name()));
        }
        None
    }

    fn form(&self, cx: &App) -> Option<ShareForm> {
        let account = self.accounts.get(self.account)?.clone();
        let owner = self.owners.get(self.owner).filter(|o| **o != account.login).cloned();
        Some(ShareForm {
            account,
            owner,
            name: self.name.read(cx).value().trim().to_owned(),
            visibility: self.visibility,
            description: self.description.read(cx).value().trim().to_owned(),
            remote: self.remote.read(cx).value().trim().to_owned(),
            message: self.message.read(cx).value().trim().to_owned(),
            files: self.files.as_ref().map(|f| f.iter().map(|p| ide_core::IpcPath(p.into())).collect()),
            resume: self.resume.clone(),
        })
    }

    /// Creates and pushes; the dialog closes when done and stays with the error otherwise.
    pub fn share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sharing || self.loading {
            return;
        }
        if let Some(problem) = self.problem(cx) {
            self.error = Some(problem);
            return cx.notify();
        }
        let Some(form) = self.form(cx) else { return };
        if self.message.read(cx).value().trim().is_empty() {
            self.error = Some("Enter the message of the initial commit".into());
            return cx.notify();
        }
        let git = self.git.read(cx);
        let initial = self.resume.is_none()
            && self.files.is_none()
            && (!matches!(git.repo, super::RepoState::Repo)
                || git.info.as_ref().is_some_and(|i| i.head_commit.is_none()));
        (self.sharing, self.error) = (true, None);
        if initial {
            let made = self.made.clone();
            let task = self.git.update(cx, |g, cx| g.share_files(self.forge.clone(), form, made, cx));
            self.task = Some(cx.spawn_in(window, async move |this, cx| {
                let result = task.await;
                this.update_in(cx, |this, _, cx| {
                    this.sharing = false;
                    match result {
                        Ok(files) if !files.is_empty() => this.files = Some(files),
                        Ok(_) => {}
                        Err(e) => this.error = Some(e.message),
                    }
                    cx.notify();
                })
                .ok();
            }));
            return cx.notify();
        }
        self.started = true;
        let task = self.git.update(cx, |g, cx| g.share(self.forge.clone(), form, cx));
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.sharing = false;
                match result {
                    Ok(repo) => {
                        this.shared = Some(repo.clone());
                        cx.emit(ShareEvent::Shared(repo));
                        window.close_dialog(cx);
                    }
                    Err((e, created)) => {
                        this.resume = created.or(this.resume.take());
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Drop for ShareDialog {
    fn drop(&mut self) {
        let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner());
        made.closed = true;
        if let Some(root) = made.root.take().filter(|_| !self.started) {
            std::fs::remove_dir_all(root.join(".git")).ok();
        }
    }
}

impl Render for ShareDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let busy = self.sharing || self.loading;
        let git = self.git.read(cx);
        let initial =
            !matches!(git.repo, super::RepoState::Repo) || git.info.as_ref().is_some_and(|i| i.head_commit.is_none());
        let label = |text: &'static str| div().w(px(110.)).flex_none().text_color(p.fg_secondary).child(text);
        let row = || div().flex().flex_row().items_center().gap_2();
        let field = |text: &'static str, input: &Entity<InputState>| {
            row().child(label(text)).child(div().flex_1().child(Input::new(input).small().disabled(busy)))
        };
        let logins = self.accounts();
        let visibilities = self.forge_visibilities();
        let picked = visibilities.iter().position(|v| *v == self.visibility);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(logins.len() > 1, |d| {
                d.child(
                    row().child(label("Account:")).child(
                        RadioGroup::horizontal("share-account")
                            .children(
                                logins
                                    .iter()
                                    .enumerate()
                                    .map(|(i, l)| Radio::new(("share-account", i)).label(l.clone())),
                            )
                            .selected_index(Some(self.account))
                            .disabled(busy)
                            .on_click(cx.listener(|this, i: &usize, _, cx| this.load(Some(*i), cx))),
                    ),
                )
            })
            .when(self.owners.len() > 1, |d| {
                d.child(
                    row().child(label("Owner:")).child(
                        RadioGroup::horizontal("share-owner")
                            .children(
                                self.owners
                                    .iter()
                                    .enumerate()
                                    .map(|(i, o)| Radio::new(("share-owner", i)).label(o.clone())),
                            )
                            .selected_index(Some(self.owner))
                            .disabled(busy)
                            .on_click(cx.listener(|this, i: &usize, _, cx| this.set_owner(*i, cx))),
                    ),
                )
            })
            .child(field("Repository name:", &self.name))
            .child(
                row().child(label("Visibility:")).child(
                    RadioGroup::horizontal("share-visibility")
                        .children(visibilities.iter().enumerate().map(|(i, v)| {
                            Radio::new(("share-visibility", i)).label(match v {
                                Visibility::Private => "Private",
                                Visibility::Public => "Public",
                                Visibility::Internal => "Internal",
                            })
                        }))
                        .selected_index(picked)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, i: &usize, _, cx| {
                            if let Some(v) = visibilities.get(*i) {
                                this.set_visibility(*v, cx);
                            }
                        })),
                ),
            )
            .child(field("Remote:", &self.remote))
            .child(field("Description:", &self.description))
            .when(initial, |d| d.child(field("Initial commit:", &self.message)))
            .when_some(self.files.clone(), |d, files| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .text_size(metrics::fs_small())
                        .child(div().text_color(p.fg_secondary).child(format!(
                            "{} files will be committed and pushed. Share again to continue:",
                            files.len()
                        )))
                        .child(div().id("share-files").max_h(px(160.)).overflow_y_scroll().children(
                            files.into_iter().enumerate().map(|(i, f)| {
                                div().debug_selector(move || format!("share-file-{i}")).text_color(p.fg_muted).child(f)
                            }),
                        )),
                )
            })
            .child(
                div()
                    .min_h(px(20.))
                    .text_size(metrics::fs_small())
                    .when(self.sharing, |d| d.text_color(p.fg_muted).child("Sharing\u{2026}"))
                    .when(self.loading, |d| d.text_color(p.fg_muted).child("Reading the accounts\u{2026}"))
                    .when_some(self.error.clone().filter(|_| !busy), |d, e| d.text_color(p.danger).child(e)),
            )
            .child(
                row()
                    .justify_end()
                    .child(
                        Button::new("share-cancel")
                            .small()
                            .label("Cancel")
                            .disabled(self.sharing)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("share-run")
                            .small()
                            .primary()
                            .label("Share")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.share(window, cx))),
                    ),
            )
    }
}

impl ShareDialog {
    fn forge_visibilities(&self) -> Vec<Visibility> {
        self.forge.visibilities().to_vec()
    }

    /// The folder of the project, for tests.
    pub fn root(&self, cx: &App) -> Option<PathBuf> {
        self.git.read(cx).key.clone()
    }
}
