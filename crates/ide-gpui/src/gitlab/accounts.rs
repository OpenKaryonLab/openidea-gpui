//! Git › GitLab › Accounts: the accounts of this machine (gitlab.com and self-hosted), each
//! checked against its server when the dialog opens (user name, avatar, scopes, or the error);
//! add one with a personal access token or by logging in through the browser (OAuth); remove one,
//! make one the default, or pin one to the open project.

use super::GitLab;
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::CancellationToken;
use ide_gitlab::{Account, AuthMethod, GITLAB_COM, User};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    List,
    AddToken,
    LogIn,
}

/// What the server said about an account's token.
#[derive(Clone, Debug)]
pub enum Check {
    Checking,
    Valid(User),
    Invalid(String),
}

pub struct AccountsDialog {
    gitlab: Entity<GitLab>,
    overlay: Entity<Overlay>,
    open: bool,
    mode: Mode,
    server: Entity<InputState>,
    token: Entity<InputState>,
    app_id: Entity<InputState>,
    ca_file: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    checks: HashMap<String, Check>,
    avatars: HashMap<String, Arc<Image>>,
    /// The account pinned to the open project (none: automatic).
    project_account: Option<String>,
    login: Option<CancellationToken>,
    focus: FocusHandle,
    tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl AccountsDialog {
    pub fn new(gitlab: Entity<GitLab>, overlay: Entity<Overlay>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let server = cx
            .new(|cx| InputState::new(window, cx).default_value(GITLAB_COM).placeholder("https://gitlab.example.com"));
        let token = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("glpat-…"));
        let app_id = cx.new(|cx| InputState::new(window, cx).placeholder("Application ID"));
        let subscriptions = vec![cx.observe(&gitlab, |_, _, cx| cx.notify())];
        Self {
            gitlab,
            overlay,
            open: false,
            mode: Mode::List,
            server,
            token,
            app_id,
            ca_file: cx.new(|cx| InputState::new(window, cx).placeholder("Optional absolute path to a PEM file")),
            busy: false,
            error: None,
            checks: HashMap::new(),
            avatars: HashMap::new(),
            project_account: None,
            login: None,
            focus: cx.focus_handle(),
            tasks: Vec::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn check(&self, id: &str) -> Option<&Check> {
        self.checks.get(id)
    }

    pub fn server_input(&self) -> &Entity<InputState> {
        &self.server
    }

    pub fn token_input(&self) -> &Entity<InputState> {
        &self.token
    }

    pub fn app_id_input(&self) -> &Entity<InputState> {
        &self.app_id
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.mode = Mode::List;
        self.error = None;
        self.gitlab.update(cx, |g, cx| g.reload(cx));
        self.read_project_account(cx);
        self.check_all(cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(login) = self.login.take() {
            login.cancel();
        }
        self.open = false;
        self.busy = false;
        cx.notify();
    }

    pub fn show_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = mode;
        self.ca_file.update(cx, |f, cx| f.set_value("", window, cx));
        self.error = None;
        if mode == Mode::LogIn {
            let server = self.server.read(cx).value().to_string();
            if let Some(id) = ide_gitlab::oauth::builtin_app_id(&server) {
                self.app_id.update(cx, |a, cx| a.set_value(id, window, cx));
            }
        }
        if mode == Mode::AddToken {
            self.token.update(cx, |t, cx| t.set_value("", window, cx));
        }
        let field = if mode == Mode::AddToken { &self.token } else { &self.server };
        field.update(cx, |f, cx| f.focus(window, cx));
        cx.notify();
    }

    fn read_project_account(&mut self, cx: &mut Context<Self>) {
        let read = self.gitlab.read(cx).backend.call(cx, |host, w| async move {
            let root = host.project(&w)?.root.clone();
            Ok(host.gitlab.project_account(&root))
        });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let chosen = read.await.ok().flatten();
            this.update(cx, |this, cx| {
                this.project_account = chosen;
                cx.notify();
            })
            .ok();
        }));
    }

    fn check_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.gitlab.read(cx).list.accounts.iter().map(|a| a.id.clone()).collect();
        let read = self.gitlab.read(cx).backend.call(cx, |host, _| async move { Ok(host.gitlab.accounts()) });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let ids = match read.await {
                Ok(list) => list.accounts.into_iter().map(|a| a.id).collect(),
                Err(_) => ids,
            };
            this.update(cx, |this, cx| {
                for id in ids {
                    this.check_account(id, cx);
                }
            })
            .ok();
        }));
    }

    /// Asks the server who the token of `id` belongs to; the answer shows on its row.
    pub fn check_account(&mut self, id: String, cx: &mut Context<Self>) {
        self.checks.insert(id.clone(), Check::Checking);
        let task =
            self.gitlab.read(cx).with_account(cx, id.clone(), |client, _| async move { client.current_user().await });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let check = match result {
                    Ok(user) => {
                        if let Some(url) = user.avatar_url.clone().filter(|_| !this.avatars.contains_key(&id)) {
                            this.load_avatar(id.clone(), url, cx);
                        }
                        Check::Valid(user)
                    }
                    Err(e) => Check::Invalid(e.message),
                };
                this.checks.insert(id, check);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn load_avatar(&mut self, id: String, url: String, cx: &mut Context<Self>) {
        let task = self
            .gitlab
            .read(cx)
            .with_account(cx, id.clone(), |client, _| async move { client.fetch_bytes(&url).await });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let Some(image) = task.await.ok().and_then(image_of) else { return };
            this.update(cx, |this, cx| {
                this.avatars.insert(id, Arc::new(image));
                cx.notify();
            })
            .ok();
        }));
    }

    fn fields(&self, cx: &App) -> (String, String) {
        (self.server.read(cx).value().trim().to_owned(), self.ca_file.read(cx).value().trim().to_owned())
    }

    /// Checks the token against the server and saves the account; an invalid token stays in
    /// the form with the server's answer.
    pub fn add_token(&mut self, cx: &mut Context<Self>) {
        let (server, ca_file) = self.fields(cx);
        let token = self.token.read(cx).value().trim().to_owned();
        self.busy = true;
        self.error = None;
        let task = self
            .gitlab
            .read(cx)
            .backend
            .call(cx, move |host, _| async move { host.gitlab.add_token(&server, &token, &ca_file).await });
        self.finish_adding(task, cx);
    }

    /// Opens the browser at the server's authorization page and waits for the redirect.
    pub fn log_in(&mut self, cx: &mut Context<Self>) {
        let (server, ca_file) = self.fields(cx);
        let app_id = self.app_id.read(cx).value().trim().to_owned();
        self.busy = true;
        self.error = None;
        let cancel = CancellationToken::new();
        self.login = Some(cancel.clone());
        let (urls, opened) = futures::channel::mpsc::unbounded::<String>();
        let task = self.gitlab.read(cx).backend.call(cx, move |host, _| async move {
            let open = move |url: &str| {
                urls.unbounded_send(url.to_owned()).ok();
            };
            host.gitlab.login_oauth(&server, &app_id, &ca_file, open, &cancel).await
        });
        self.tasks.push(cx.spawn(async move |_, cx| {
            use futures::StreamExt as _;
            let mut opened = opened;
            while let Some(url) = opened.next().await {
                cx.update(|cx| cx.open_url(&url));
            }
        }));
        self.finish_adding(task, cx);
    }

    fn finish_adding(
        &mut self,
        task: Task<ide_core::IdeResult<(Account, ide_host::agent_secrets::Kept)>>,
        cx: &mut Context<Self>,
    ) {
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.login = None;
                match result {
                    Ok((account, kept)) => {
                        this.mode = Mode::List;
                        if kept == ide_host::agent_secrets::Kept::LocalFile {
                            this.overlay.update(cx, |o, cx| {
                                o.notify(
                                    Level::Warning,
                                    "No credential store: the GitLab token is kept in an owner-only file of the IDE's data",
                                    cx,
                                )
                            });
                        }
                        this.gitlab.update(cx, |g, cx| g.reload(cx));
                        this.check_account(account.id, cx);
                    }
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn cancel_login(&mut self, cx: &mut Context<Self>) {
        if let Some(login) = self.login.take() {
            login.cancel();
        }
        self.busy = false;
        cx.notify();
    }

    pub fn ask_remove(&mut self, account: Account, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity();
        let prompt = Prompt {
            title: "Remove GitLab Account".into(),
            body: crate::locale::message("Remove {name} and forget its token?", "name", &account.label()),
            input: None,
            choices: vec![
                Choice::new("Remove", move |_, _, cx| me.update(cx, |d, cx| d.remove(account.id, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn remove(&mut self, id: String, cx: &mut Context<Self>) {
        self.checks.remove(&id);
        self.avatars.remove(&id);
        self.run(cx, move |host| host.gitlab.remove(&id));
    }

    pub fn set_default(&mut self, id: String, cx: &mut Context<Self>) {
        self.run(cx, move |host| host.gitlab.set_default(&id));
    }

    /// Pins `id` to the open project, or (none) goes back to picking by the remotes.
    pub fn set_project_account(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.project_account = id.clone();
        let task = self.gitlab.read(cx).backend.call(cx, move |host, w| async move {
            let root = host.project(&w)?.root.clone();
            host.gitlab.set_project_account(&root, id.as_deref())
        });
        self.after(task, cx);
    }

    fn run(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&ide_host::Host) -> ide_core::IdeResult<()> + Send + 'static,
    ) {
        let task = self.gitlab.read(cx).backend.call(cx, move |host, _| async move { f(&host) });
        self.after(task, cx);
    }

    fn after(&mut self, task: Task<ide_core::IdeResult<()>>, cx: &mut Context<Self>) {
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.error = Some(e.message);
                }
                this.gitlab.update(cx, |g, cx| g.reload(cx));
                cx.notify();
            })
            .ok();
        }));
    }

    fn token_page(&self, cx: &App) -> String {
        let server = ide_gitlab::normalize_server(&self.server.read(cx).value()).unwrap_or_else(|_| GITLAB_COM.into());
        format!("{server}/-/user_settings/personal_access_tokens?name=OpenIDEA&scopes=api,read_user")
    }

    fn account_row(&self, i: usize, account: &Account, default: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let check = self.checks.get(&account.id).cloned();
        let avatar: AnyElement = match self.avatars.get(&account.id) {
            Some(image) => img(ImageSource::Image(image.clone())).size(px(32.)).rounded_full().into_any_element(),
            None => crate::titlebar::avatar(&account.username, px(32.), cx).into_any_element(),
        };
        let (title, detail, detail_color) = match &check {
            Some(Check::Valid(user)) => {
                (user.name.clone(), format!("{} · {}", account.label(), scopes(account)), p.fg_muted)
            }
            Some(Check::Invalid(why)) => (account.label(), why.clone(), p.danger),
            Some(Check::Checking) => (account.label(), "Checking\u{2026}".into(), p.fg_muted),
            None => (account.label(), scopes(account), p.fg_muted),
        };
        let pinned = self.project_account.as_deref() == Some(account.id.as_str());
        let method = match account.auth {
            AuthMethod::Token => "Token",
            AuthMethod::OAuth => "OAuth",
        };
        let (id_default, id_pin, id_check, id_remove) =
            (account.id.clone(), account.id.clone(), account.id.clone(), account.clone());
        div()
            .id(("gitlab-account", i))
            .debug_selector(move || format!("gitlab-account-{i}"))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .p(px(6.))
            .rounded(metrics::control_radius())
            .hover(|d| d.bg(p.hover))
            .child(avatar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.))
                            .items_center()
                            .child(div().truncate().text_color(p.fg_strong).child(title))
                            .child(tag(method, p.fg_muted, cx))
                            .when(default, |d| d.child(tag("Default", p.accent, cx)))
                            .when(pinned, |d| d.child(tag("This project", p.success, cx)))
                            .when(account.ca_pem.is_some(), |d| d.child(tag("Custom CA", p.warning, cx))),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("gitlab-account-detail-{i}"))
                            .truncate()
                            .text_size(metrics::fs_small())
                            .text_color(detail_color)
                            .child(detail),
                    ),
            )
            .child(
                Button::new(("gitlab-account-check", i))
                    .small()
                    .ghost()
                    .label("Check")
                    .on_click(cx.listener(move |this, _, _, cx| this.check_account(id_check.clone(), cx))),
            )
            .when(!default, |d| {
                d.child(
                    Button::new(("gitlab-account-default", i))
                        .small()
                        .ghost()
                        .label("Set Default")
                        .on_click(cx.listener(move |this, _, _, cx| this.set_default(id_default.clone(), cx))),
                )
            })
            .child(
                Button::new(("gitlab-account-pin", i))
                    .small()
                    .ghost()
                    .label(if pinned { "Automatic" } else { "Use for Project" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = (!pinned).then(|| id_pin.clone());
                        this.set_project_account(next, cx)
                    })),
            )
            .child(
                Button::new(("gitlab-account-remove", i))
                    .small()
                    .ghost()
                    .label("Remove")
                    .on_click(cx.listener(move |this, _, window, cx| this.ask_remove(id_remove.clone(), window, cx))),
            )
    }

    fn list_body(&self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let g = self.gitlab.read(cx);
        let default = g.list.default_account.clone();
        let accounts = g.list.accounts.clone();
        let link = g.link.as_ref().map(|l| format!("This project: {} on {}", l.project, l.account.label()));
        let rows: Vec<AnyElement> = accounts
            .iter()
            .enumerate()
            .map(|(i, a)| self.account_row(i, a, default.as_deref() == Some(&a.id), cx).into_any_element())
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .id("gitlab-accounts-list")
                    .debug_selector(|| "gitlab-accounts-list".to_owned())
                    .min_h(px(120.))
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .border_1()
                    .border_color(p.border_popup)
                    .rounded(metrics::control_radius())
                    .p(px(4.))
                    .when(rows.is_empty(), |d| {
                        d.child(div().p(px(12.)).text_color(p.fg_muted).child(
                            "No GitLab accounts. Add one with a personal access token or log in through the browser.",
                        ))
                    })
                    .children(rows),
            )
            .children(link.map(|l| div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(l)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        Button::new("gitlab-add-token")
                            .label("Add with Token\u{2026}")
                            .on_click(cx.listener(|this, _, window, cx| this.show_mode(Mode::AddToken, window, cx))),
                    )
                    .child(
                        Button::new("gitlab-log-in")
                            .label("Log In via GitLab\u{2026}")
                            .on_click(cx.listener(|this, _, window, cx| this.show_mode(Mode::LogIn, window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("gitlab-accounts-close")
                            .primary()
                            .label("Close")
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
    }

    fn form_body(&self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let login = self.mode == Mode::LogIn;
        let row = |label: &'static str, field: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(110.)).text_color(p.fg_secondary).child(label))
                .child(div().flex_1().child(field))
        };
        let token_page = self.token_page(cx);
        let busy = self.busy;
        let mut body =
            div().flex().flex_col().gap(px(8.)).child(row("Server URL", Input::new(&self.server).into_any_element()));
        if login {
            body = body.child(row("Application ID", Input::new(&self.app_id).into_any_element())).child(
                div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!(
                    "The OAuth application on the server must be non-confidential, have the api and read_user scopes and the redirect URI {}.",
                    ide_gitlab::oauth::redirect_uri(ide_gitlab::oauth::REDIRECT_PORT)
                )),
            );
        } else {
            body = body.child(row("Token", Input::new(&self.token).into_any_element())).child(
                div()
                    .id("gitlab-token-page")
                    .debug_selector(|| "gitlab-token-page".to_owned())
                    .text_size(metrics::fs_small())
                    .text_color(p.link)
                    .cursor_pointer()
                    .child("Create a token with the api scope\u{2026}")
                    .on_click(move |_, _, cx| cx.open_url(&token_page)),
            );
        }
        body.child(row("CA bundle", Input::new(&self.ca_file).into_any_element()))
        .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(
            "For a private CA, supply its certificate bundle. This account will trust only those roots and still verify the server name.",
        ))
        .children(
            self.error
                .clone()
                .map(|e| div().debug_selector(|| "gitlab-accounts-error".to_owned()).text_color(p.danger).child(e)),
        )
        .when(busy && login, |d| {
            d.child(div().text_color(p.fg_muted).child("Waiting for the browser\u{2026} Finish the sign-in there."))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .child(Button::new("gitlab-form-back").label(if busy && login { "Cancel" } else { "Back" }).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.cancel_login(cx);
                        this.show_mode(Mode::List, window, cx)
                    }),
                ))
                .child(
                    div().debug_selector(|| "gitlab-form-run".to_owned()).child(
                        Button::new("gitlab-form-run")
                            .primary()
                            .label(if login { "Log In" } else { "Add Account" })
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if login { this.log_in(cx) } else { this.add_token(cx) }
                                },
                            )),
                    ),
                ),
        )
    }
}

fn scopes(account: &Account) -> String {
    if account.scopes.is_empty() { "scopes unknown".into() } else { account.scopes.join(", ") }
}

fn tag(text: &'static str, color: Hsla, _cx: &App) -> Div {
    div()
        .px(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(color)
        .text_color(color)
        .text_size(metrics::fs_tiny())
        .child(text)
}

/// An avatar image from its bytes (PNG, JPEG, GIF or WebP).
fn image_of(bytes: Vec<u8>) -> Option<Image> {
    let format = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xff, 0xd8, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', ..] => ImageFormat::Gif,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        _ => return None,
    };
    Some(Image::from_bytes(format, bytes))
}

impl Focusable for AccountsDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AccountsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let p = *theme::palette(cx);
        let (title, body) = match self.mode {
            Mode::List => ("GitLab Accounts", self.list_body(cx)),
            Mode::AddToken => ("Add GitLab Account", self.form_body(cx)),
            Mode::LogIn => ("Log In to GitLab", self.form_body(cx)),
        };
        div()
            .id("gitlab-accounts-scrim")
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.mode == Mode::List {
                        this.close(cx);
                    } else {
                        this.cancel_login(cx);
                        this.show_mode(Mode::List, window, cx);
                    }
                }
            }))
            .child(
                div()
                    .debug_selector(|| "gitlab-accounts".to_owned())
                    .w(px(640.))
                    .max_w(relative(0.95))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .rounded(metrics::DIALOG_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.dialog)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child(title))
                    .child(body),
            )
            .into_any_element()
    }
}
