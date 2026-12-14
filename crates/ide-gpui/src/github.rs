//! GitHub views: the accounts page (Settings › Version Control › GitHub of the web, `GithubSettingsPage.tsx`):
//! the `gh` keyring accounts with their status against the project's repository and the account the project uses
//! (`vcs.github.account`), which the pull requests and the commit checks then run as.

pub mod actions;
pub mod issues;
pub mod pulls;

use crate::backend::Backend;
use crate::forge::{Account, AccountStatus, Forge};
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_host::github_auth::GhProjectAccountStatus;
use ide_host::ops::vcs::commands as vcs;
use std::sync::Arc;

/// What the page shows: the accounts, the one the project uses and how each reaches the project's repository.
#[derive(Clone, Debug, Default)]
pub struct AccountsState {
    pub status: GhProjectAccountStatus,
    /// `owner/name` of the project's GitHub remote (`origin` first).
    pub repo: Option<String>,
    pub access: Vec<(String, AccountStatus)>,
}

impl AccountsState {
    pub fn access_of(&self, login: &str) -> Option<&AccountStatus> {
        self.access.iter().find(|(l, _)| l == login).map(|(_, s)| s)
    }
}

fn accounts_of(status: &GhProjectAccountStatus) -> Vec<Account> {
    status
        .accounts
        .iter()
        .map(|a| Account { forge: "github", host: "github.com".into(), login: a.login.clone(), active: a.active })
        .collect()
}

/// Reads the accounts and probes each against the project's repository.
async fn read(
    host: Arc<ide_host::Host>,
    w: Arc<str>,
    forge: Arc<dyn Forge>,
    set: Option<String>,
) -> IdeResult<AccountsState> {
    let status = match set {
        Some(login) => ide_host::ops::project::gh_set_project_account(&host, &w, login).await?,
        None => ide_host::ops::project::gh_project_account_status(&host, &w).await?,
    };
    let mut remotes = vcs::vcs_remotes(&host, &w, None).await.unwrap_or_default();
    remotes.sort_by_key(|r| r.name != "origin");
    let repo = remotes.iter().find_map(|r| forge.repo_of_remote(r.resolved_url.as_deref().unwrap_or(&r.url)));
    let accounts = accounts_of(&status);
    let probe = (forge.clone(), repo.clone());
    let access = ide_host::ops::blocking(move || {
        Ok(std::thread::scope(|s| {
            let handles: Vec<_> = accounts
                .iter()
                .map(|a| {
                    let (forge, repo) = (&probe.0, probe.1.as_deref());
                    s.spawn(move || (a.login.clone(), forge.status(a, repo)))
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect::<Vec<_>>()
        }))
    })
    .await?;
    Ok(AccountsState { status, repo, access })
}

/// Git › GitHub Accounts…: refreshes on open, on Refresh and when the window comes back to the front (after a
/// `gh auth login` in a terminal).
pub struct AccountsPage {
    backend: Backend,
    forge: Arc<dyn Forge>,
    state: Option<AccountsState>,
    error: Option<String>,
    loading: bool,
    generation: u64,
    task: Option<Task<()>>,
    _activation: Option<Subscription>,
}

pub fn open_accounts(backend: Backend, window: &mut Window, cx: &mut App) -> Entity<AccountsPage> {
    let page = cx.new(|cx| AccountsPage::new(backend, Arc::new(crate::forge::GitHub), window, cx));
    let body = page.clone();
    window.open_dialog(cx, move |d, _, _| {
        d.title("GitHub Accounts").w(px(560.)).on_ok(|_, _, _| true).child(body.clone())
    });
    page
}

impl AccountsPage {
    pub fn new(backend: Backend, forge: Arc<dyn Forge>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh(cx);
            }
        });
        let mut this = Self {
            backend,
            forge,
            state: None,
            error: None,
            loading: false,
            generation: 0,
            task: None,
            _activation: Some(activation),
        };
        this.refresh(cx);
        this
    }

    pub fn state(&self) -> Option<&AccountsState> {
        self.state.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load(None, cx);
    }

    /// The account the project uses; `""` is Automatic (gh's active account, no token set for the project).
    pub fn choose(&mut self, login: String, cx: &mut Context<Self>) {
        self.load(Some(login), cx);
    }

    fn load(&mut self, set: Option<String>, cx: &mut Context<Self>) {
        self.generation += 1;
        let (generation, forge) = (self.generation, self.forge.clone());
        self.loading = true;
        let task = self.backend.call(cx, move |host, w| read(host, w, forge, set));
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(state) => (this.state, this.error) = (Some(state), None),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Render for AccountsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let hint = self.forge.sign_in_hint();
        let Some(state) = self.state.clone() else {
            let text = match (&self.error, self.loading) {
                (Some(e), _) => e.clone(),
                (None, true) => "Reading the GitHub accounts\u{2026}".into(),
                (None, false) => String::new(),
            };
            return div().flex().flex_col().gap_2().child(text).into_any_element();
        };
        let configured = state.status.configured_account.clone();
        let logins: Vec<String> = state.status.accounts.iter().map(|a| a.login.clone()).collect();
        let picked =
            if configured.is_empty() { Some(0) } else { logins.iter().position(|l| *l == configured).map(|i| i + 1) };
        let rows: Vec<AnyElement> = state
            .status
            .accounts
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let access = state.access_of(&a.login).cloned();
                let tint = match &access {
                    Some(AccountStatus::Ready) => p.fg_muted,
                    Some(_) => p.danger,
                    None => p.fg_muted,
                };
                div()
                    .debug_selector(move || format!("gh-account-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(2.))
                    .child(div().flex_1().truncate().child(if a.active {
                        format!("{} (gh's active account)", a.login)
                    } else {
                        a.login.clone()
                    }))
                    .child(div().text_color(tint).child(access.map_or_else(|| "\u{2026}".to_owned(), |s| s.label())))
                    .into_any_element()
            })
            .collect();
        let no_accounts = rows.is_empty();
        let names = logins.clone();
        let choices = std::iter::once(
            Radio::new(("gh-account-choice", 0usize)).label("Automatic (gh's active account)"),
        )
        .chain(logins.iter().enumerate().map(|(i, l)| Radio::new(("gh-account-choice", i + 1)).label(l.clone())));
        let effective = state.status.effective_account.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_color(p.fg_muted).child(match &state.repo {
                Some(repo) => format!("Repository: {repo}"),
                None => "The project has no GitHub remote".into(),
            }))
            .child(
                div()
                    .id("gh-accounts")
                    .border_1()
                    .border_color(p.border_popup)
                    .rounded(metrics::control_radius())
                    .when(no_accounts, |d| d.child(div().px_2().text_color(p.fg_muted).child("No accounts")))
                    .children(rows),
            )
            .when(!state.status.gh_installed, |d| {
                d.child(div().text_color(p.danger).child("Install the GitHub CLI (`gh`) to use GitHub accounts"))
            })
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child("Account for this project"))
            .child(
                RadioGroup::vertical("gh-account-choice")
                    .children(choices)
                    .selected_index(picked)
                    .disabled(self.loading)
                    .on_click(cx.listener(move |this, i: &usize, _, cx| {
                        let login =
                            if *i == 0 { String::new() } else { names.get(*i - 1).cloned().unwrap_or_default() };
                        this.choose(login, cx);
                    })),
            )
            .children(state.status.suggested_account.clone().filter(|_| configured.is_empty()).map(|s| {
                let login = s.clone();
                Button::new("gh-use-suggested")
                    .small()
                    .label(format!("Use {s} for this project"))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(login.clone(), cx)))
            }))
            .child(div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(match effective {
                Some(login) if !configured.is_empty() => {
                    format!("Pull requests, commit checks, fetch and push run as {login}.")
                }
                Some(login) => format!("Pull requests and commit checks run as gh's active account, {login}."),
                None => "No account is signed in.".into(),
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_color(p.fg_muted).text_size(metrics::fs_small()).child(hint))
                    .child(
                        Button::new("gh-accounts-refresh")
                            .small()
                            .label("Refresh")
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
            .into_any_element()
    }
}
