//! Deployment (`features/deployment`): Tools › Deployment › Configuration…, Upload to the default server,
//! Sync with Deployed and the Remote Host tool window. Remote work that fails for an unknown host key or a
//! missing or wrong password asks for it and tries again, the way the web version's `withSsh` does.

use crate::backend::Backend;
use crate::dialog;
use crate::icons;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::remote_settings::{
    DeploymentMapping, DeploymentServer, DeploymentSettings, DeploymentType, SshAuth, SshConfiguration,
};
use ide_core::{IdeError, IdeResult, IpcPath};
use ide_host::ops;
use ide_remote::{SyncAction, SyncEntry, SyncStatus, SyncStep, TransferReport};
use ide_ssh::{FsConnection, RemoteEntry};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

actions!(deployment, [UploadToDefaultServer, SyncWithDeployed, BrowseRemoteHost, DeploymentConfiguration]);

/// The filesystem a server's files are reached through.
pub fn connection(server: &DeploymentServer) -> FsConnection {
    match server.kind {
        DeploymentType::Sftp => FsConnection::Sftp { ssh: server.ssh_config.clone() },
        DeploymentType::Ftp | DeploymentType::Ftps => FsConnection::Ftp {
            server: server.id.clone(),
            secure: server.kind == DeploymentType::Ftps,
            ftp: server.ftp.clone(),
        },
        DeploymentType::Local => FsConnection::Local,
    }
}

/// The key a server's password is kept under: its SSH configuration, or `ftp:` and the server for FTP.
pub fn secret_key(server: &DeploymentServer) -> String {
    match server.kind {
        DeploymentType::Sftp => server.ssh_config.clone(),
        DeploymentType::Ftp | DeploymentType::Ftps => ide_ssh::ftp::secret_key(&server.id),
        DeploymentType::Local => server.id.clone(),
    }
}

/// The server Upload and Sync use: the default one, or the only one.
pub fn default_server(settings: &DeploymentSettings) -> Option<&DeploymentServer> {
    settings
        .servers
        .iter()
        .find(|s| s.id == settings.default_server)
        .or_else(|| if settings.servers.len() == 1 { settings.servers.first() } else { None })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remedy {
    TrustHostKey,
    Secret,
}

/// What the user can do about a failed connection (`model.ts` `sshRemedy`).
pub fn remedy(kind: ErrorKind, message: &str, auth: SshAuth) -> Option<Remedy> {
    if message.starts_with("Unknown SSH host key") {
        return Some(Remedy::TrustHostKey);
    }
    if kind != ErrorKind::PermissionDenied || (message.starts_with("SSH host key ") && message.contains("has changed"))
    {
        return None;
    }
    let asks = ["SSH password required", "SSH key passphrase required", "cannot decrypt SSH key"];
    if asks.iter().any(|p| message.starts_with(p))
        || message.starts_with("FTP password required")
        || message.starts_with("FTP authentication failed")
    {
        return Some(Remedy::Secret);
    }
    if message.starts_with("SSH authentication failed") && auth != SshAuth::OpenSsh {
        return Some(Remedy::Secret);
    }
    None
}

/// The default choice of Sync with Deployed for a file (`model.ts` `defaultSyncAction`).
pub fn default_action(status: SyncStatus) -> Option<SyncAction> {
    match status {
        SyncStatus::LocalOnly | SyncStatus::LocalNewer | SyncStatus::Different => Some(SyncAction::Upload),
        SyncStatus::RemoteOnly | SyncStatus::RemoteNewer => Some(SyncAction::Download),
        SyncStatus::Same => None,
    }
}

pub fn status_text(status: SyncStatus) -> &'static str {
    match status {
        SyncStatus::LocalOnly => "Local only",
        SyncStatus::RemoteOnly => "Remote only",
        SyncStatus::LocalNewer => "Local is newer",
        SyncStatus::RemoteNewer => "Remote is newer",
        SyncStatus::Different => "Contents differ",
        SyncStatus::Same => "Identical",
    }
}

fn action_text(action: Option<SyncAction>) -> &'static str {
    match action {
        None => "Skip",
        Some(SyncAction::Upload) => "Upload",
        Some(SyncAction::Download) => "Download",
        Some(SyncAction::DeleteRemote) => "Delete remote",
        Some(SyncAction::DeleteLocal) => "Delete local",
    }
}

/// `3 files uploaded to web`, with the errors and skipped files when there are any.
pub fn report_text(verb: &str, report: &TransferReport, server: &str) -> String {
    let n = report.files;
    let key = match (verb == "uploaded to", n == 1) {
        (true, true) => "{count} file uploaded to {server}",
        (true, false) => "{count} files uploaded to {server}",
        (false, true) => "{count} file synchronized with {server}",
        (false, false) => "{count} files synchronized with {server}",
    };
    let mut text = crate::locale::messages(key, &[("count", &n.to_string()), ("server", server)]);
    if report.skipped > 0 {
        text = crate::locale::messages(
            "{text}, {count} skipped",
            &[("text", &text), ("count", &report.skipped.to_string())],
        );
    }
    for e in report.errors.iter().take(5) {
        text.push_str(&format!("\n{}: {}", e.path, e.message));
    }
    text
}

/// An id made of `name`'s letters and digits, unique among `taken`.
pub fn new_id(name: &str, taken: &[String]) -> String {
    let base: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let base = if base.is_empty() { "server".to_owned() } else { base };
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// What the Add Server form holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerForm {
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub user: String,
    pub password: String,
    pub save_password: bool,
    pub root: String,
}

/// The SSH configuration and deployment server the form adds, given the ids already used.
pub fn server_from(
    form: &ServerForm,
    ssh_ids: &[String],
    server_ids: &[String],
) -> (SshConfiguration, DeploymentServer) {
    let id = new_id(&form.name, server_ids);
    let ssh_id = new_id(&format!("deploy-{id}"), ssh_ids);
    let ssh = SshConfiguration {
        id: ssh_id.clone(),
        name: form.name.clone(),
        host: form.host.trim().to_owned(),
        port: form.port,
        user: form.user.trim().to_owned(),
        auth: if form.password.is_empty() { SshAuth::OpenSsh } else { SshAuth::Password },
        key_file: String::new(),
        save_secret: form.save_password,
    };
    let server = DeploymentServer {
        kind: DeploymentType::Sftp,
        id,
        name: form.name.trim().to_owned(),
        ssh_config: ssh_id,
        root_path: form.root.trim().to_owned(),
        mappings: vec![DeploymentMapping { local: String::new(), deployment: "/".into(), web: String::new() }],
        ..Default::default()
    };
    (ssh, server)
}

// ---------------------------------------------------------------------------------------------------------------
// Password prompt

pub enum PasswordEvent {
    /// The password and whether to save it; `None` when cancelled.
    Answer(Option<(String, bool)>),
}

pub struct PasswordPrompt {
    pub title: String,
    pub error: Option<String>,
    pub input: Entity<InputState>,
    pub save: bool,
    focus: FocusHandle,
}

impl EventEmitter<PasswordEvent> for PasswordPrompt {}

impl PasswordPrompt {
    pub fn new(title: String, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        cx.subscribe(&input, |this, _, event: &gpui_kit::component::input::InputEvent, cx| {
            if matches!(event, gpui_kit::component::input::InputEvent::PressEnter { .. }) {
                this.ok(cx);
            }
        })
        .detach();
        input.update(cx, |i, cx| i.focus(window, cx));
        Self { title, error, input, save: false, focus: cx.focus_handle() }
    }

    pub fn ok(&mut self, cx: &mut Context<Self>) {
        let secret = self.input.read(cx).value().to_string();
        cx.emit(PasswordEvent::Answer(Some((secret, self.save))));
    }
}

impl Render for PasswordPrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "deploy-password-error".into()).text_color(p.danger).child(e))
            })
            .child(div().child(crate::locale::text("Password:")))
            .child(Input::new(&self.input).small())
            .child(
                Checkbox::new("deploy-password-save")
                    .label(crate::locale::text("Save password"))
                    .checked(self.save)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.save = *checked;
                        cx.notify();
                    })),
            );
        let cancel = Button::new("deploy-password-cancel")
            .debug_selector(|| "deploy-password-cancel".into())
            .small()
            .label(crate::locale::text("Cancel"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PasswordEvent::Answer(None))))
            .into_any_element();
        let ok = Button::new("deploy-password-ok")
            .debug_selector(|| "deploy-password-ok".into())
            .small()
            .primary()
            .label(crate::locale::text("OK"))
            .on_click(cx.listener(|this, _, _, cx| this.ok(cx)))
            .into_any_element();
        let me = cx.weak_entity();
        dialog::modal(
            "deploy-password",
            self.title.clone(),
            px(400.),
            &self.focus,
            body,
            vec![cancel, ok],
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(PasswordEvent::Answer(None))).ok();
            },
            cx,
        )
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Deployment Configuration

pub enum ConfigEvent {
    Add(ServerForm),
    Remove(String),
    SetDefault(String),
    Close,
}

pub struct ConfigDialog {
    pub servers: Vec<DeploymentServer>,
    pub default_server: String,
    pub name: Entity<InputState>,
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub user: Entity<InputState>,
    pub password: Entity<InputState>,
    pub root: Entity<InputState>,
    pub save_password: bool,
    pub error: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<ConfigEvent> for ConfigDialog {}

impl ConfigDialog {
    pub fn new(settings: &DeploymentSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
            let placeholder = placeholder.to_owned();
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let name = field("web server", window, cx);
        let host = field("example.com", window, cx);
        let port = field("22", window, cx);
        let user = field("user", window, cx);
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let root = field("/var/www", window, cx);
        name.update(cx, |i, cx| i.focus(window, cx));
        Self {
            servers: settings.servers.clone(),
            default_server: settings.default_server.clone(),
            name,
            host,
            port,
            user,
            password,
            root,
            save_password: true,
            error: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn set_servers(&mut self, settings: &DeploymentSettings, cx: &mut Context<Self>) {
        self.servers = settings.servers.clone();
        self.default_server = settings.default_server.clone();
        cx.notify();
    }

    /// Fills the form, as typing would.
    pub fn fill(&mut self, form: &ServerForm, window: &mut Window, cx: &mut Context<Self>) {
        let port = form.port.map(|p| p.to_string()).unwrap_or_default();
        for (input, value) in [
            (&self.name, &form.name),
            (&self.host, &form.host),
            (&self.port, &port),
            (&self.user, &form.user),
            (&self.password, &form.password),
            (&self.root, &form.root),
        ] {
            let value = value.clone();
            input.update(cx, |i, cx| i.set_value(value, window, cx));
        }
        self.save_password = form.save_password;
        cx.notify();
    }

    pub fn form(&self, cx: &App) -> Result<ServerForm, String> {
        let text = |i: &Entity<InputState>| i.read(cx).value().trim().to_owned();
        let port = text(&self.port);
        let port =
            if port.is_empty() {
                None
            } else {
                Some(port.parse::<u16>().map_err(|_| {
                    crate::locale::message("\u{201c}{port}\u{201d} is not a port number", "port", &port)
                })?)
            };
        let form = ServerForm {
            name: text(&self.name),
            host: text(&self.host),
            port,
            user: text(&self.user),
            password: self.password.read(cx).value().to_string(),
            save_password: self.save_password,
            root: text(&self.root),
        };
        if form.name.is_empty() {
            return Err(crate::locale::text("Enter a name for the server").to_string());
        }
        if form.host.is_empty() {
            return Err(crate::locale::text("Enter the host to connect to").to_string());
        }
        Ok(form)
    }

    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.form(cx) {
            Ok(form) => {
                self.error = None;
                for input in [&self.name, &self.host, &self.port, &self.user, &self.password, &self.root] {
                    input.update(cx, |i, cx| i.set_value("", window, cx));
                }
                cx.emit(ConfigEvent::Add(form));
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }
}

impl Render for ConfigDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let servers: Vec<AnyElement> = self
            .servers
            .iter()
            .map(|s| {
                let default = s.id == self.default_server;
                let (id, set) = (s.id.clone(), s.id.clone());
                let text =
                    if default { crate::locale::message("{name} (default)", "name", &s.name) } else { s.name.clone() };
                let make_default = Button::new(SharedString::from(format!("deploy-default-{}", s.id)))
                    .debug_selector({
                        let id = s.id.clone();
                        move || format!("deploy-default-{id}")
                    })
                    .small()
                    .label(crate::locale::text("Use as Default"))
                    .disabled(default)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::SetDefault(set.clone()))))
                    .into_any_element();
                let remove = Button::new(SharedString::from(format!("deploy-remove-{}", s.id)))
                    .debug_selector({
                        let id = s.id.clone();
                        move || format!("deploy-remove-{id}")
                    })
                    .small()
                    .label(crate::locale::text("Remove"))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfigEvent::Remove(id.clone()))))
                    .into_any_element();
                dialog::list_row(
                    SharedString::from(format!("deploy-server-{}", s.id)),
                    text,
                    vec![make_default, remove],
                    cx,
                )
                .into_any_element()
            })
            .collect();
        let row = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(90.)).flex_none().text_color(p.fg_secondary).child(crate::locale::text(label)))
                .child(div().flex_1().child(Input::new(input).small()))
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(dialog::heading("Servers", cx))
            .children(servers)
            .when(self.servers.is_empty(), |d| d.child(dialog::hint("No deployment servers", cx)))
            .child(dialog::heading("Add SFTP Server", cx))
            .child(row("Name:", &self.name))
            .child(row("Host:", &self.host))
            .child(row("Port:", &self.port))
            .child(row("User name:", &self.user))
            .child(row("Password:", &self.password))
            .child(row("Root path:", &self.root))
            .child(
                Checkbox::new("deploy-save-password")
                    .label(crate::locale::text("Save password"))
                    .checked(self.save_password)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.save_password = *checked;
                        cx.notify();
                    })),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "deploy-config-error".into()).text_color(p.danger).child(e))
            });
        let add = Button::new("deploy-add")
            .debug_selector(|| "deploy-add".into())
            .small()
            .label(crate::locale::text("Add Server"))
            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx)))
            .into_any_element();
        let close = Button::new("deploy-config-close")
            .debug_selector(|| "deploy-config-close".into())
            .small()
            .primary()
            .label(crate::locale::text("Close"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ConfigEvent::Close)))
            .into_any_element();
        let me = cx.weak_entity();
        dialog::modal(
            "deploy-config",
            "Deployment Configuration",
            px(520.),
            &self.focus,
            body,
            vec![add, close],
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(ConfigEvent::Close)).ok();
            },
            cx,
        )
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Sync with Deployed

pub enum SyncEvent {
    Run(Vec<SyncStep>),
    Close,
}

pub struct SyncDialog {
    pub server: String,
    /// The files that differ, in path order.
    pub entries: Vec<SyncEntry>,
    pub choices: HashMap<String, Option<SyncAction>>,
    pub running: bool,
    pub error: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<SyncEvent> for SyncDialog {}

impl SyncDialog {
    pub fn new(server: String, entries: Vec<SyncEntry>, cx: &mut Context<Self>) -> Self {
        let mut entries: Vec<SyncEntry> = entries.into_iter().filter(|e| e.status != SyncStatus::Same).collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let choices = entries.iter().map(|e| (e.path.clone(), default_action(e.status))).collect();
        Self { server, entries, choices, running: false, error: None, focus: cx.focus_handle() }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn steps(&self) -> Vec<SyncStep> {
        self.entries
            .iter()
            .filter_map(|e| {
                self.choices.get(&e.path).copied().flatten().map(|action| SyncStep { path: e.path.clone(), action })
            })
            .collect()
    }

    /// Includes or skips a file.
    pub fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.iter().find(|e| e.path == path) else { return };
        let action = match self.choices.get(path).copied().flatten() {
            Some(_) => None,
            None => default_action(entry.status),
        };
        self.choices.insert(path.to_owned(), action);
        cx.notify();
    }

    pub fn run(&mut self, cx: &mut Context<Self>) {
        let steps = self.steps();
        if self.running || steps.is_empty() {
            return;
        }
        self.running = true;
        self.error = None;
        cx.emit(SyncEvent::Run(steps));
        cx.notify();
    }
}

impl Render for SyncDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let rows: Vec<AnyElement> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let action = self.choices.get(&e.path).copied().flatten();
                let path = e.path.clone();
                let selector = format!("sync-row-{}", e.path);
                div()
                    .id(("sync-row", i))
                    .debug_selector(move || selector)
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.hover))
                    .child(
                        Checkbox::new(("sync-check", i))
                            .checked(action.is_some())
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&path, cx))),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(e.path.clone()))
                    .child(div().w(px(120.)).text_color(p.fg_muted).child(crate::locale::text(status_text(e.status))))
                    .child(div().w(px(90.)).text_color(p.fg_secondary).child(crate::locale::text(action_text(action))))
                    .into_any_element()
            })
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_color(p.fg_muted).child(if self.entries.is_empty() {
                crate::locale::text("Local and remote files are identical").to_string()
            } else {
                crate::locale::message(
                    if self.entries.len() == 1 { "{count} file differs" } else { "{count} files differ" },
                    "count",
                    &self.entries.len().to_string(),
                )
            }))
            .child(
                div()
                    .id("sync-list")
                    .debug_selector(|| "sync-list".into())
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "sync-error".into()).text_color(p.danger).child(e))
            });
        let close = Button::new("sync-cancel")
            .debug_selector(|| "sync-cancel".into())
            .small()
            .label(crate::locale::text("Close"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SyncEvent::Close)))
            .into_any_element();
        let run = Button::new("sync-run")
            .debug_selector(|| "sync-run".into())
            .small()
            .primary()
            .label(crate::locale::text("Synchronize"))
            .disabled(self.running || self.steps().is_empty())
            .on_click(cx.listener(|this, _, _, cx| this.run(cx)))
            .into_any_element();
        let me = cx.weak_entity();
        dialog::modal(
            "sync-dialog",
            crate::locale::message("Sync with Deployed to {server}", "server", &self.server),
            px(620.),
            &self.focus,
            body,
            vec![close, run],
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(SyncEvent::Close)).ok();
            },
            cx,
        )
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Remote Host tool window

/// Sets the SSH configurations apart from the deployment servers in [`RemoteHostPanel::server`].
const SSH_PREFIX: &str = "ssh:";

/// What the Remote Host tool window shows the files of.
#[derive(Clone)]
pub enum HostTarget {
    Deployment(DeploymentServer),
    Ssh(SshConfiguration),
}

impl HostTarget {
    pub fn id(&self) -> String {
        match self {
            Self::Deployment(server) => server.id.clone(),
            Self::Ssh(config) => format!("{SSH_PREFIX}{}", config.id),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Deployment(server) => server.name.clone(),
            Self::Ssh(config) => {
                let name = config.name.trim();
                format!("SSH: {}", if name.is_empty() { config.label() } else { name.to_owned() })
            }
        }
    }

    pub fn connection(&self) -> FsConnection {
        match self {
            Self::Deployment(server) => connection(server),
            Self::Ssh(config) => FsConnection::Sftp { ssh: config.id.clone() },
        }
    }

    pub fn secret_key(&self) -> String {
        match self {
            Self::Deployment(server) => secret_key(server),
            Self::Ssh(config) => config.id.clone(),
        }
    }
}

/// The deployment servers, then the SSH configurations that name a host.
pub fn host_targets(deployment: &DeploymentSettings, ssh: &[SshConfiguration]) -> Vec<HostTarget> {
    let servers = deployment.servers.iter().cloned().map(HostTarget::Deployment);
    let hosts = ssh.iter().filter(|c| !c.host.trim().is_empty()).cloned().map(HostTarget::Ssh);
    servers.chain(hosts).collect()
}

/// The folder above `path`; none above the root.
pub fn parent_folder(path: &str) -> Option<String> {
    let (parent, name) = path.trim_end_matches('/').rsplit_once('/')?;
    (!name.is_empty()).then(|| if parent.is_empty() { "/".to_owned() } else { parent.to_owned() })
}

pub enum RemoteHostEvent {
    Configure,
    /// The root of the server, then its listing, through the workspace (which can ask for passwords).
    Load(String),
    Open(String, RemoteEntry),
}

pub struct RemoteHostPanel {
    pub targets: Vec<HostTarget>,
    pub server: Option<String>,
    pub root: Option<String>,
    pub listings: BTreeMap<String, Vec<RemoteEntry>>,
    pub expanded: HashSet<String>,
    pub error: Option<String>,
    pub loading: bool,
    pub selected: Option<String>,
    /// The folder of an SSH host to show; its home without one.
    pub folder: Option<String>,
    /// The path field of an SSH host, and the text the panel last put there.
    path: Option<(Entity<InputState>, String)>,
    backend: Backend,
    focus: FocusHandle,
    started: bool,
    generation: u64,
}

impl EventEmitter<RemoteHostEvent> for RemoteHostPanel {}

struct HostRow {
    depth: usize,
    entry: RemoteEntry,
}

impl RemoteHostPanel {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        Self {
            targets: Vec::new(),
            server: None,
            root: None,
            listings: BTreeMap::new(),
            expanded: HashSet::new(),
            error: None,
            loading: false,
            selected: None,
            folder: None,
            path: None,
            backend,
            focus: cx.focus_handle(),
            started: false,
            generation: 0,
        }
    }

    /// Counts the times the list started over; an answer from an earlier one is stale.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn current(&self) -> Option<&HostTarget> {
        self.server.as_ref().and_then(|id| self.targets.iter().find(|t| &t.id() == id))
    }

    /// Takes the servers from the settings; a change of server starts over.
    pub fn set_settings(&mut self, settings: &DeploymentSettings, ssh: &[SshConfiguration], cx: &mut Context<Self>) {
        self.targets = host_targets(settings, ssh);
        if self.current().is_none() {
            let next = default_server(settings).map(|s| s.id.clone()).or(self.targets.first().map(HostTarget::id));
            self.choose(next, cx);
        } else if self.started && self.root.is_none() && !self.loading && self.error.is_none() {
            self.refresh(cx);
        }
        cx.notify();
    }

    pub fn choose(&mut self, server: Option<String>, cx: &mut Context<Self>) {
        self.folder = None;
        self.load(server, cx);
    }

    /// Shows this folder of the SSH host (`~` is its home).
    pub fn go(&mut self, folder: String, cx: &mut Context<Self>) {
        self.folder = Some(folder);
        self.load(self.server.clone(), cx);
    }

    fn load(&mut self, server: Option<String>, cx: &mut Context<Self>) {
        self.generation += 1;
        self.server = server;
        self.root = None;
        self.listings.clear();
        self.expanded.clear();
        self.error = None;
        self.selected = None;
        self.loading = false;
        // Nothing connects before the tool window shows.
        if !self.started {
            return;
        }
        if let Some(id) = self.server.clone() {
            self.loading = true;
            cx.emit(RemoteHostEvent::Load(id));
        }
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load(self.server.clone(), cx);
    }

    /// The root a [`RemoteHostEvent::Load`] resolved, and its entries.
    pub fn loaded(
        &mut self,
        server: &str,
        generation: u64,
        result: IdeResult<(String, Vec<RemoteEntry>)>,
        cx: &mut Context<Self>,
    ) {
        if self.server.as_deref() != Some(server) || self.generation != generation {
            return;
        }
        self.loading = false;
        match result {
            Ok((root, entries)) => {
                self.listings.insert(root.clone(), entries);
                self.root = Some(root);
                self.error = None;
            }
            Err(e) => self.error = Some(e.message),
        }
        cx.notify();
    }

    pub fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_owned());
            if !self.listings.contains_key(path) {
                self.list(path.to_owned(), cx);
            }
        }
        cx.notify();
    }

    /// Lists a folder of the connected server (the root resolved, so the password is known by now).
    fn list(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(connection) = self.current().map(HostTarget::connection) else { return };
        let (p, generation) = (path.clone(), self.generation);
        let task = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::deploy::remote_list(&host, connection, p).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(entries) => {
                        this.listings.insert(path, entries);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Every listed entry, wherever it is.
    pub fn entry(&self, path: &str) -> Option<&RemoteEntry> {
        self.listings.values().flatten().find(|e| e.path == path)
    }

    fn rows(&self) -> Vec<HostRow> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            self.push_rows(root, 0, &mut out);
        }
        out
    }

    fn push_rows(&self, dir: &str, depth: usize, out: &mut Vec<HostRow>) {
        let Some(entries) = self.listings.get(dir) else { return };
        let mut sorted: Vec<&RemoteEntry> = entries.iter().collect();
        sorted.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        for e in sorted {
            out.push(HostRow { depth, entry: e.clone() });
            if e.is_dir && self.expanded.contains(&e.path) {
                self.push_rows(&e.path, depth + 1, out);
            }
        }
    }
}

impl RemoteHostPanel {
    /// The path field of an SSH host with the buttons to its parent and home folders.
    fn path_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.root.clone().or(self.folder.clone()).unwrap_or_else(|| "~".to_owned());
        let input = match &mut self.path {
            Some((input, text)) => {
                if *text != shown {
                    input.update(cx, |i, cx| i.set_value(shown.clone(), window, cx));
                    *text = shown;
                }
                input.clone()
            }
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).default_value(shown.clone()));
                cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        let folder = input.read(cx).value().trim().to_owned();
                        this.go(if folder.is_empty() { "~".to_owned() } else { folder }, cx);
                    }
                })
                .detach();
                self.path = Some((input.clone(), shown));
                input
            }
        };
        let parent = self.root.as_deref().and_then(parent_folder);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .py_1()
            .child(
                Button::new("rh-parent")
                    .debug_selector(|| "rh-parent".into())
                    .small()
                    .ghost()
                    .child(icons::icon("arrow-up", px(16.), cx))
                    .tooltip(crate::locale::text("Parent Folder"))
                    .disabled(parent.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(parent) = parent.clone() {
                            this.go(parent, cx);
                        }
                    })),
            )
            .child(
                Button::new("rh-home")
                    .debug_selector(|| "rh-home".into())
                    .small()
                    .ghost()
                    .label("~")
                    .tooltip(crate::locale::text("Home Folder"))
                    .on_click(cx.listener(|this, _, _, cx| this.go("~".to_owned(), cx))),
            )
            .child(
                div()
                    .debug_selector(|| "rh-path".into())
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&input).small().aria_label(crate::locale::text("Remote path"))),
            )
            .into_any_element()
    }
}

impl Focusable for RemoteHostPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RemoteHostPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started {
            self.started = true;
            cx.emit(RemoteHostEvent::Load(String::new()));
        }
        let p = *theme::palette(cx);
        let panel = div()
            .id("remote-host-panel")
            .key_context("RemoteHostPanel")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .text_color(p.fg);
        if self.targets.is_empty() {
            return panel.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_color(p.fg_muted)
                            .child(crate::locale::text("No deployment servers or SSH configurations")),
                    )
                    .child(
                        Button::new("rh-configure")
                            .debug_selector(|| "rh-configure".into())
                            .small()
                            .label(crate::locale::text("Configure\u{2026}"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(RemoteHostEvent::Configure))),
                    ),
            );
        }
        let path_bar = matches!(self.current(), Some(HostTarget::Ssh(_))).then(|| self.path_bar(window, cx));
        let servers: Vec<AnyElement> = self
            .targets
            .iter()
            .map(|target| {
                let id = target.id();
                let chosen = self.server.as_ref() == Some(&id);
                let selector = format!("rh-server-{id}");
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .px_2()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(metrics::control_radius())
                    .when(chosen, |d| d.bg(p.selected).text_color(p.fg_strong))
                    .when(!chosen, |d| d.hover(|d| d.bg(p.hover)))
                    .child(target.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(Some(id.clone()), cx)))
                    .into_any_element()
            })
            .collect();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(div().flex_1().min_w_0().flex().flex_row().gap_1().overflow_hidden().children(servers))
            .child(
                div()
                    .id("rh-refresh")
                    .debug_selector(|| "rh-refresh".into())
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.toolbar_hover))
                    .tooltip(theme::tooltip("Refresh"))
                    .child(icons::icon("refresh", px(16.), cx))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            );
        let rows: Vec<AnyElement> = self
            .rows()
            .into_iter()
            .enumerate()
            .map(|(i, row)| {
                let e = row.entry;
                let selected = self.selected.as_deref() == Some(e.path.as_str());
                let (path, toggle_path) = (e.path.clone(), e.path.clone());
                let is_dir = e.is_dir;
                let open = self.expanded.contains(&e.path);
                let selector = format!("rh-{}", e.path);
                let icon = if is_dir { "folder" } else { icons::file_icon_name(&e.name) };
                div()
                    .id(("rh-row", i))
                    .debug_selector(move || selector)
                    .h(px(24.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .pl(px(6. + row.depth as f32 * 16.))
                    .pr_2()
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .child(if is_dir {
                        icons::icon(if open { "chevron-down" } else { "chevron-right" }, px(16.), cx).into_any_element()
                    } else {
                        div().w(px(16.)).into_any_element()
                    })
                    .child(icons::icon(icon, px(16.), cx))
                    .child(div().whitespace_nowrap().child(e.name.clone()))
                    .when(!is_dir, |d| {
                        d.child(div().text_color(p.fg_muted).whitespace_nowrap().child(size_text(e.size)))
                    })
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.selected = Some(path.clone());
                        if is_dir {
                            this.toggle(&toggle_path, cx);
                        } else if event.click_count() >= 2
                            && let (Some(server), Some(entry)) = (this.server.clone(), this.entry(&path).cloned())
                        {
                            cx.emit(RemoteHostEvent::Open(server, entry));
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        panel
            .child(header)
            .when_some(self.root.clone().filter(|_| path_bar.is_none()), |d, root| {
                d.child(div().px_2().py_1().text_color(p.fg_muted).text_size(metrics::fs_small()).child(root))
            })
            .children(path_bar)
            .when(self.loading, |d| {
                d.child(div().px_2().py_1().text_color(p.fg_muted).child(crate::locale::text("Connecting\u{2026}")))
            })
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "rh-error".into()).px_2().py_1().text_color(p.danger).child(e))
            })
            .child(div().id("rh-tree").flex_1().min_h_0().overflow_y_scroll().children(rows))
    }
}

/// `1.2 KB`.
pub fn size_text(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut v = bytes as f64 / 1024.;
    let mut i = 0;
    while v >= 1024. && i < units.len() - 1 {
        v /= 1024.;
        i += 1;
    }
    if v < 10. { format!("{v:.1} {}", units[i]) } else { format!("{} {}", v.round(), units[i]) }
}

/// The IPC form of local paths.
pub fn ipc(paths: &[PathBuf]) -> Vec<IpcPath> {
    paths.iter().map(|p| IpcPath::from(p.as_path())).collect()
}

/// A failed transfer with nothing moved reads as its first error.
pub fn failure(report: &TransferReport) -> Option<IdeError> {
    (report.files == 0 && !report.errors.is_empty())
        .then(|| IdeError::new(ErrorKind::Internal, report.errors[0].message.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn remedies_follow_the_error_text() {
        let denied = ErrorKind::PermissionDenied;
        assert_eq!(
            remedy(ErrorKind::Internal, "Unknown SSH host key for x", SshAuth::Password),
            Some(Remedy::TrustHostKey)
        );
        assert_eq!(remedy(denied, "SSH password required for deploy@h", SshAuth::Password), Some(Remedy::Secret));
        assert_eq!(remedy(denied, "SSH authentication failed for deploy@h", SshAuth::Password), Some(Remedy::Secret));
        assert_eq!(remedy(denied, "SSH authentication failed for deploy@h", SshAuth::OpenSsh), None);
        assert_eq!(remedy(denied, "SSH host key for h has changed", SshAuth::Password), None);
        assert_eq!(remedy(ErrorKind::Internal, "SSH authentication failed", SshAuth::Password), None);
    }

    #[test]
    fn new_ids_are_kebab_case_and_unique() {
        assert_eq!(new_id("Web Server #1", &[]), "web-server-1");
        assert_eq!(new_id("web", &["web".into(), "web-2".into()]), "web-3");
        assert_eq!(new_id("!!", &[]), "server");
    }

    #[test]
    fn a_form_adds_a_password_server_mapped_at_its_root() {
        let form = ServerForm {
            name: "Web".into(),
            host: " example.com ".into(),
            port: Some(2222),
            user: "deploy".into(),
            password: "secret".into(),
            save_password: false,
            root: "/srv/www".into(),
        };
        let (ssh, server) = server_from(&form, &["deploy-web".into()], &[]);
        assert_eq!((ssh.id.as_str(), ssh.host.as_str(), ssh.auth), ("deploy-web-2", "example.com", SshAuth::Password));
        assert_eq!(
            (server.id.as_str(), server.ssh_config.as_str(), server.root_path.as_str()),
            ("web", "deploy-web-2", "/srv/www")
        );
        assert_eq!(server.mappings[0].deployment, "/");
        assert_eq!(connection(&server), FsConnection::Sftp { ssh: "deploy-web-2".into() });
    }

    #[test]
    fn ftp_passwords_are_kept_apart_from_ssh_passwords_of_the_same_name() {
        let server =
            |kind| DeploymentServer { id: "prod".into(), ssh_config: "prod".into(), kind, ..Default::default() };
        assert_eq!(secret_key(&server(DeploymentType::Sftp)), "prod");
        assert_eq!(secret_key(&server(DeploymentType::Ftp)), "ftp:prod");
        assert_eq!(secret_key(&server(DeploymentType::Ftps)), "ftp:prod");
    }

    #[test]
    fn remote_host_lists_the_ssh_configurations_that_name_a_host() {
        let deployment = DeploymentSettings { servers: vec![server("a")], ..Default::default() };
        let config = |id: &str, name: &str, host: &str| SshConfiguration {
            id: id.into(),
            name: name.into(),
            host: host.into(),
            ..Default::default()
        };
        let ssh = [config("a", "", "box"), config("b", "Build", "ci"), config("c", "Empty", " ")];
        let targets = host_targets(&deployment, &ssh);
        assert_eq!(targets.iter().map(HostTarget::id).collect::<Vec<_>>(), ["a", "ssh:a", "ssh:b"]);
        assert_eq!(targets[2].label(), "SSH: Build");
        assert_eq!(targets[1].connection(), FsConnection::Sftp { ssh: "a".into() });
    }

    #[test]
    fn the_parent_of_a_remote_folder() {
        assert_eq!(parent_folder("/srv/app").as_deref(), Some("/srv"));
        assert_eq!(parent_folder("/srv/").as_deref(), Some("/"));
        assert_eq!(parent_folder("/"), None);
    }

    #[test]
    fn the_default_server_is_the_chosen_or_the_only_one() {
        let server = |id: &str| DeploymentServer { id: id.into(), ..Default::default() };
        let mut s = DeploymentSettings { servers: vec![server("a")], ..Default::default() };
        assert_eq!(default_server(&s).map(|s| s.id.as_str()), Some("a"));
        s.servers.push(server("b"));
        assert!(default_server(&s).is_none());
        s.default_server = "b".into();
        assert_eq!(default_server(&s).map(|s| s.id.as_str()), Some("b"));
    }

    #[test]
    fn sync_defaults_upload_local_changes_and_skip_identical_files() {
        assert_eq!(default_action(SyncStatus::LocalOnly), Some(SyncAction::Upload));
        assert_eq!(default_action(SyncStatus::Different), Some(SyncAction::Upload));
        assert_eq!(default_action(SyncStatus::RemoteNewer), Some(SyncAction::Download));
        assert_eq!(default_action(SyncStatus::Same), None);
        assert_eq!(size_text(1536), "1.5 KB");
    }
}
