//! Projects on other machines: the connect dialog, and the connection of a window whose project runs on an
//! `openidea-server` over SSH or in a dev container. Such a window never opens its project in the local host.

mod client;
mod container;
mod ports;
mod session;
mod ssh;
mod transport;
mod view;

use crate::backend::Backend;
use crate::locale;
use crate::workspace::Workspace;
pub(crate) use client::check_trust;
#[cfg(test)]
pub(crate) use client::testing;
use gpui_kit::component::input::InputState;
use gpui_kit::*;
use ide_core::IdeResult;
pub use ports::PortsPanel;
pub use session::{Opened, PortRow, RemoteSession, SessionEvent, State};
use std::collections::BTreeSet;
pub use transport::Port;
use transport::{Prepared, Target};

pub fn open(cx: &mut App) {
    open_window(None, cx)
}

pub fn reopen_container(folder: std::path::PathBuf, cx: &mut App) {
    open_window(Some(Target::Container(folder)), cx);
}

fn open_window(start: Option<Target>, cx: &mut App) {
    let height = px(if start.is_some() { 220. } else { 500. });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(560.), height), cx))),
        ..Default::default()
    };
    if let Err(e) = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| {
            let mut this = ConnectWindow::new(window, cx);
            if let Some(target) = start {
                this.container = true;
                this.attempt(target, Action::Connect, window, cx);
            }
            this
        })
    }) {
        tracing::error!("Could not open remote development window: {e}");
    }
}

#[derive(Clone, Copy)]
enum Action {
    Test,
    Browse,
    Connect,
}

/// Remote Development: picks a host and folder, asks for the trust they need, then opens the project in an IDE
/// window of its own and closes.
struct ConnectWindow {
    local: Backend,
    host: Entity<InputState>,
    path: Entity<InputState>,
    secret: Entity<InputState>,
    password: bool,
    hosts: BTreeSet<String>,
    folders: Vec<String>,
    pending_key: Option<(Target, Action)>,
    pending_trust: Option<(Target, Prepared)>,
    /// The failed container start Try Again repeats.
    failed: Option<Target>,
    /// Opened for a dev container: there is no host to enter.
    container: bool,
    busy: bool,
    status: String,
}

impl ConnectWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let local = Backend::for_window(cx);
        let mut hosts: BTreeSet<_> = local.host.ssh.configs().iter().map(|c| c.label()).collect();
        if let Some(config) = &local.host.ssh.files().config
            && let Ok(text) = std::fs::read_to_string(config)
        {
            hosts.extend(ssh::aliases(&text));
        }
        window.set_window_title(&locale::text("Remote Development"));
        cx.on_release(|this, cx| this.local.close_window(cx)).detach();
        let host = cx.new(|cx| InputState::new(window, cx).placeholder(locale::text("user@host or SSH alias")));
        cx.subscribe_in(&host, window, |this, _, event: &gpui_kit::component::input::InputEvent, window, cx| {
            if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                this.secret.update(cx, |s, cx| s.set_value("", window, cx));
                this.folders.clear();
                cx.notify();
            }
        })
        .detach();
        let path = cx.new(|cx| InputState::new(window, cx).default_value("~"));
        let secret = cx.new(|cx| InputState::new(window, cx).masked(true));
        for input in [&host, &path, &secret] {
            cx.subscribe_in(input, window, |this, _, event: &gpui_kit::component::input::InputEvent, window, cx| {
                let asked = this.pending_key.is_some() || this.pending_trust.is_some();
                if matches!(event, gpui_kit::component::input::InputEvent::PressEnter { .. }) && !asked {
                    this.begin(Action::Connect, window, cx);
                }
            })
            .detach();
        }
        host.update(cx, |s, cx| s.focus(window, cx));
        Self {
            local,
            host,
            path,
            secret,
            hosts,
            password: false,
            folders: Vec::new(),
            pending_key: None,
            pending_trust: None,
            failed: None,
            container: false,
            busy: false,
            status: String::new(),
        }
    }

    fn change_auth(&mut self, password: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.password != password {
            self.secret.update(cx, |s, cx| s.set_value("", window, cx));
            self.password = password;
            cx.notify();
        }
    }

    /// One request at a time: the form is locked until `task` answers.
    fn wait<T: 'static>(
        &mut self,
        task: Task<IdeResult<T>>,
        then: impl FnOnce(&mut Self, IdeResult<T>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                if let Err(ref e) = result {
                    this.status = e.message.clone();
                }
                then(this, result, window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn begin(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let target = ssh::Target::new(
            &self.local.host,
            &self.host.read(cx).value(),
            &self.path.read(cx).value(),
            self.password,
            self.secret.read(cx).value().to_string(),
        );
        match target {
            Ok(target) => self.attempt(Target::Ssh(target), action, window, cx),
            Err(e) => {
                self.status = e.message;
                cx.notify();
            }
        }
    }

    fn attempt(&mut self, target: Target, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_key = None;
        self.pending_trust = None;
        self.failed = None;
        self.status = locale::message("Connecting to {host}\u{2026}", "host", &target.label());
        let request = target.clone();
        enum Response {
            Test(String),
            Browse(Vec<String>),
            Connect(Prepared),
        }
        let task = self.local.call(cx, move |host, _| async move {
            match (request, action) {
                (Target::Ssh(ssh), Action::Test) => ssh.test(&host).await.map(Response::Test),
                (Target::Ssh(ssh), Action::Browse) => ssh.folders(&host).await.map(Response::Browse),
                (request, _) => request.prepare(&host).await.map(Response::Connect),
            }
        });
        self.wait(
            task,
            move |this, result, window, cx| match result {
                Err(e) if e.message.starts_with("Unknown SSH host key for ") => {
                    this.pending_key = Some((target, action))
                }
                Err(e) if ssh::credential_error(&e) => {
                    this.secret.update(cx, |s, cx| s.set_value("", window, cx));
                }
                Err(_) => this.failed = Some(target).filter(|t| matches!(t, Target::Container(_))),
                Ok(Response::Test(message)) => this.status = message,
                Ok(Response::Browse(folders)) => {
                    this.status = locale::text("Select a folder, then browse again or connect.").to_string();
                    this.folders = folders;
                }
                Ok(Response::Connect(prepared)) if Workspace::show_remote(&prepared.location, cx) => {
                    window.remove_window()
                }
                Ok(Response::Connect(prepared)) => {
                    if matches!(this.local.host.trust.remote_decision(&prepared.location), Ok(Some(true))) {
                        this.connect(target, prepared, window, cx);
                    } else {
                        let values = [("folder", prepared.root.as_str()), ("host", &target.label())];
                        this.status = locale::messages(
                            match &target {
                                Target::Ssh(_) => {
                                    "Trust {folder} on {host}? Opening a project may run code on this host."
                                }
                                Target::Container(_) => {
                                    "Reopen {folder} in its development container? Building the container can run project commands on this computer."
                                }
                            },
                            &values,
                        );
                        this.pending_trust = Some((target, prepared));
                    }
                }
            },
            window,
            cx,
        );
    }

    fn trust_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((target, action)) = self.pending_key.take() else { return };
        let Target::Ssh(ssh) = &target else { return };
        let id = ssh.id();
        let task =
            self.local.call(cx, move |host, _| async move { ide_host::ops::ssh::ssh_trust_host(&host, id).await });
        self.wait(
            task,
            move |this, result, window, cx| {
                if result.is_ok() {
                    this.attempt(target, action, window, cx);
                }
            },
            window,
            cx,
        );
    }

    fn trust_project(&mut self, trust: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((target, prepared)) = self.pending_trust.take() else { return };
        match self.local.host.trust.decide_remote(&prepared.location, trust) {
            Err(e) => self.status = e.message,
            Ok(()) if trust => self.connect(target, prepared, window, cx),
            Ok(()) if self.container => window.remove_window(),
            Ok(()) => self.status = locale::text("Project not opened.").to_string(),
        }
        cx.notify();
    }

    fn connect(&mut self, target: Target, prepared: Prepared, window: &mut Window, cx: &mut Context<Self>) {
        self.status = locale::text(match &target {
            Target::Ssh(_) => "Starting the remote server\u{2026}",
            Target::Container(_) => "Building the container and starting its server\u{2026}",
        })
        .to_string();
        let location = prepared.location.clone();
        // A backend per attempt: what an earlier connection reported is not the new one's.
        let (backend, notices) = match Backend::for_remote_window(&location, cx) {
            Ok(made) => made,
            Err(e) => {
                self.status = e.message;
                return cx.notify();
            }
        };
        let data = self.local.dirs.data.clone();
        let (remote, label) = (backend.host.clone(), backend.window.clone());
        let task = self.local.call(cx, move |host, _| async move {
            session::connect(prepared, &host, data, &remote, &label, Default::default()).await
        });
        self.wait(
            task,
            move |this, result, window, cx| match result {
                Ok(connected) => {
                    let opened = Opened { backend, notices, target, location, connected };
                    if Workspace::open_remote(opened, cx).is_some() {
                        window.remove_window();
                    } else {
                        this.status = locale::text("Cannot open a window for the project.").to_string();
                    }
                }
                Err(_) => {
                    backend.close_window(cx);
                    this.failed = Some(target).filter(|t| matches!(t, Target::Container(_)));
                }
            },
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[gpui_kit::test]
    fn changing_the_authentication_clears_the_secret(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            Backend::init(cx, crate::backend::Dirs::under(tmp.path())).unwrap();
            crate::theme::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let dialog = cx.new(|cx| ConnectWindow::new(window, cx));
                dialog.update(cx, |this, cx| {
                    for password in [true, false] {
                        this.secret.update(cx, |s, cx| s.set_value("private", window, cx));
                        this.change_auth(password, window, cx);
                        assert!(this.secret.read(cx).value().is_empty());
                    }
                });
                dialog
            })
            .unwrap();
        });
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_container_is_built_for_the_folder_as_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let opened = tmp.path().join("opened");
        std::os::unix::fs::symlink(&real, &opened).unwrap();
        let (host, _) = client::testing::server_host(tmp.path());
        host.trust.inherit(&real).unwrap();
        let prepared = Target::Container(opened.clone()).prepare(&host).await.unwrap();
        // Not canonicalised: on Windows that would name `\\?\C:\…` to the Dev Containers CLI.
        assert_eq!(prepared.container_folder(), Some(opened.as_path()));
    }
}
