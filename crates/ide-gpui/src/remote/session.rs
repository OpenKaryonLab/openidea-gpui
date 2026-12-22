//! The connection of one remote window: its state, the retries after a drop and the forwarded ports.

use super::transport::{Connected, Port, Prepared, Target, Transport, Tunnel};
use super::{container, ssh};
use crate::backend::Backend;
use crate::locale;
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use ide_host::Host;
use ide_host::remote_link::LinkEvent;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How long to wait before each reconnect the window makes by itself.
const RETRIES: [u64; 3] = [2, 5, 15];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Connected,
    Connecting,
    /// Reconnects by itself in so many seconds.
    Waiting(u64),
    /// Only the user reconnects from here.
    Lost,
    /// Another window or machine has the project now.
    TakenOver,
    /// The credential was refused (`true`: a password, else a key's passphrase).
    Credential(bool),
    /// The host's key is not trusted.
    HostKey,
}

pub enum SessionEvent {
    /// `restarted`: by another server than before, which knows none of the documents, terminals and runs.
    Reconnected { restarted: bool },
}

/// What a window needs to open a project the connect dialog connected to.
pub struct Opened {
    pub backend: Backend,
    pub notices: UnboundedReceiver<LinkEvent>,
    pub target: Target,
    pub location: String,
    pub connected: Connected,
}

pub struct RemoteSession {
    backend: Backend,
    /// This machine's host: SSH connections, trust and containers are its.
    local: Arc<Host>,
    data: PathBuf,
    target: Target,
    pub location: String,
    pub root: String,
    state: State,
    /// The server the window's documents, terminals and runs belong to.
    instance: String,
    /// Why the connection is gone.
    message: String,
    transport: Option<Transport>,
    tunnels: BTreeMap<Port, Tunnel>,
    listening: BTreeSet<Port>,
    /// The ports the user forwarded or stopped forwarding, kept across reconnects.
    choices: BTreeMap<Port, bool>,
    ports_error: Option<String>,
    listing: bool,
    retries: usize,
    /// Counts the connection attempts; the answer to an earlier one is stale.
    attempt: u64,
    timer: Option<Task<()>>,
    _notices: Task<()>,
}

impl EventEmitter<SessionEvent> for RemoteSession {}

/// One line of the Ports tool window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortRow {
    pub port: Port,
    /// The port of this machine that leads there.
    pub local: Option<u16>,
    pub listening: bool,
}

impl RemoteSession {
    pub fn new(opened: Opened, cx: &mut Context<Self>) -> Self {
        let Opened { backend, mut notices, target, location, connected } = opened;
        let task = cx.spawn(async move |this, cx| {
            while let Some(event) = notices.next().await {
                if this.update(cx, |this, cx| this.on_link(event, cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            local: Backend::core(cx).host(),
            data: Backend::data_dir(cx),
            instance: backend.host.remote_link().map(|l| l.instance()).unwrap_or_default(),
            backend,
            target,
            location,
            root: connected.root,
            state: State::Connected,
            message: String::new(),
            transport: Some(connected.transport),
            tunnels: connected.tunnels,
            listening: BTreeSet::new(),
            choices: BTreeMap::new(),
            ports_error: None,
            listing: false,
            retries: 0,
            attempt: 0,
            timer: None,
            _notices: task,
        }
    }

    pub fn label(&self) -> String {
        self.target.label()
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn is_connected(&self) -> bool {
        self.state == State::Connected
    }

    /// What the status bar says.
    pub fn status(&self) -> String {
        let label = self.label();
        match &self.state {
            State::Connected => label,
            State::Connecting => locale::message("{host}: connecting\u{2026}", "host", &label),
            State::Waiting(_) | State::Lost | State::Credential(_) | State::HostKey => {
                locale::message("{host}: disconnected", "host", &label)
            }
            State::TakenOver => locale::message("{host}: opened elsewhere", "host", &label),
        }
    }

    /// The line of the banner while there is no connection.
    pub fn notice(&self) -> Option<String> {
        let label = self.label();
        Some(match &self.state {
            State::Connected => return None,
            State::Connecting => locale::message("Connecting to {host}\u{2026}", "host", &label),
            State::Waiting(s) => locale::messages(
                "Connection to {host} lost. Reconnecting in {seconds} s\u{2026} {reason}",
                &[("host", &label), ("seconds", &s.to_string()), ("reason", &self.message)],
            ),
            State::Lost => {
                locale::messages("Connection to {host} lost. {reason}", &[("host", &label), ("reason", &self.message)])
            }
            State::TakenOver => locale::text(
                "Another window opened this remote project and took over its session. Reconnect to take it back.",
            )
            .to_string(),
            State::Credential(true) => locale::messages(
                "{reason} Enter the password of {host}.",
                &[("host", &label), ("reason", &self.message)],
            ),
            State::Credential(false) => locale::messages(
                "{reason} Enter the key passphrase for {host}.",
                &[("host", &label), ("reason", &self.message)],
            ),
            State::HostKey => self.message.clone(),
        })
    }

    fn on_link(&mut self, event: LinkEvent, cx: &mut Context<Self>) {
        match event {
            LinkEvent::TakenOver => {
                self.state = State::TakenOver;
                self.drop_connection();
            }
            LinkEvent::Closed if self.state == State::Connected => {
                let ended = self.transport.clone();
                self.drop_connection();
                self.message.clear();
                match ended {
                    Some(Transport::Container(container)) => self.explain_container(container, cx),
                    _ => self.retry(cx),
                }
            }
            // A failed attempt answers for itself.
            LinkEvent::Closed => {}
        }
        cx.notify();
    }

    fn drop_connection(&mut self) {
        self.transport = None;
        self.tunnels.clear();
        self.listening.clear();
        self.ports_error = None;
        self.listing = false;
        self.attempt += 1;
    }

    /// A container killed for lack of memory is not worth a retry: say so instead.
    fn explain_container(&mut self, container: Arc<container::Container>, cx: &mut Context<Self>) {
        self.state = State::Connecting;
        let attempt = self.attempt;
        let check = self.backend.call(cx, move |_, _| async move {
            Ok(tokio::task::spawn_blocking(move || container.oom()).await.ok().flatten())
        });
        cx.spawn(async move |this, cx| {
            let found = check.await.ok().flatten();
            this.update(cx, |this, cx| {
                if this.attempt != attempt {
                    return;
                }
                match found {
                    Some(reason) => (this.state, this.message) = (State::Lost, reason),
                    None => this.retry(cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        let Some(delay) = RETRIES.get(self.retries).copied() else {
            self.state = State::Lost;
            return;
        };
        self.retries += 1;
        self.state = State::Waiting(delay);
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(delay)).await;
            this.update(cx, |this, cx| this.connect(cx)).ok();
        }));
    }

    /// The Reconnect button: now, with a new credential when one was asked for.
    pub fn reconnect(&mut self, secret: Option<String>, cx: &mut Context<Self>) {
        if matches!(self.state, State::Connected | State::Connecting) {
            return;
        }
        if let (Some(secret), Target::Ssh(target)) = (secret, &mut self.target) {
            target.replace_secret(secret);
        }
        self.retries = 0;
        self.connect(cx);
    }

    /// The host's key was shown and accepted.
    pub fn trust_host_key(&mut self, cx: &mut Context<Self>) {
        let Target::Ssh(target) = &self.target else { return };
        let (local, id) = (self.local.clone(), target.id());
        let task =
            self.backend.call(cx, move |_, _| async move { ide_host::ops::ssh::ssh_trust_host(&local, id).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => this.reconnect(None, cx),
                Err(e) => {
                    this.message = e.message;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.timer = None;
        self.state = State::Connecting;
        self.attempt += 1;
        let attempt = self.attempt;
        let (local, data, target) = (self.local.clone(), self.data.clone(), self.target.clone());
        let (location, choices) = (self.location.clone(), self.choices.clone());
        let task = self.backend.call(cx, move |remote, w| async move {
            let prepared = target.prepare(&local).await?;
            if prepared.location != location {
                return Err(IdeError::invalid(
                    "The remote project location changed. Open a new remote window to connect.",
                ));
            }
            connect(prepared, &local, data, &remote, &w, choices).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.attempt == attempt {
                    this.connected(result, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn connected(&mut self, result: IdeResult<Connected>, cx: &mut Context<Self>) {
        match result {
            // Lost again before this answer came.
            Ok(_) if !self.backend.host.remote_link().is_some_and(|l| l.connected()) => self.retry(cx),
            Ok(connected) => {
                self.state = State::Connected;
                self.retries = 0;
                self.message.clear();
                self.transport = Some(connected.transport);
                self.tunnels = connected.tunnels;
                let instance = self.backend.host.remote_link().map(|l| l.instance()).unwrap_or_default();
                let restarted = instance.is_empty() || instance != self.instance;
                self.instance = instance;
                cx.emit(SessionEvent::Reconnected { restarted });
            }
            Err(e) => {
                self.message = e.message.clone();
                match (&mut self.target, &e) {
                    (_, e) if e.message.starts_with("Unknown SSH host key for ") => self.state = State::HostKey,
                    // A rejected credential must not be retried on the automatic backoff timer.
                    (Target::Ssh(target), e) if ssh::credential_error(e) => {
                        target.replace_secret(String::new());
                        self.state = State::Credential(target.uses_password());
                    }
                    (_, e) if matches!(e.kind, ErrorKind::PermissionDenied | ErrorKind::InvalidInput) => {
                        self.state = State::Lost
                    }
                    _ => self.retry(cx),
                }
            }
        }
        cx.notify();
    }

    /// The listening ports and the forwarded ones.
    pub fn ports(&self) -> Vec<PortRow> {
        let all: BTreeSet<&Port> =
            self.listening.iter().chain(self.tunnels.keys()).chain(self.choices.keys()).collect();
        all.into_iter()
            .map(|port| PortRow {
                port: port.clone(),
                local: self.tunnels.get(port).map(Tunnel::port),
                listening: self.listening.contains(port),
            })
            .collect()
    }

    pub fn ports_error(&self) -> Option<&str> {
        self.ports_error.as_deref()
    }

    /// Asks the project's machine which ports are open there.
    pub fn list_ports(&mut self, cx: &mut Context<Self>) {
        let Some(transport) = self.transport.clone().filter(|_| !self.listing) else { return };
        self.listing = true;
        let attempt = self.attempt;
        let task = self.backend.call_trusted(cx, move |_, _| async move { transport.listeners().await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.attempt != attempt {
                    return;
                }
                this.listing = false;
                match result {
                    Ok(ports) => (this.listening, this.ports_error) = (ports, None),
                    Err(e) => this.ports_error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn stop_forwarding(&mut self, port: &Port, cx: &mut Context<Self>) {
        if self.tunnels.remove(port).is_some() {
            self.choices.insert(port.clone(), false);
            cx.notify();
        }
    }

    pub fn forward(&mut self, port: Port, cx: &mut Context<Self>) {
        let Some(transport) = self.transport.clone().filter(|_| !self.tunnels.contains_key(&port)) else { return };
        let (attempt, wanted) = (self.attempt, port.clone());
        let task = self.backend.call_trusted(cx, move |_, _| async move { transport.forward(&wanted).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.attempt != attempt {
                    return;
                }
                match result {
                    Ok(tunnel) => {
                        this.choices.insert(port.clone(), true);
                        this.tunnels.insert(port, tunnel);
                        this.ports_error = None;
                    }
                    Err(e) => this.ports_error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Connects and forwards the ports the user chose before.
pub(super) async fn connect(
    prepared: Prepared,
    local: &Host,
    data: PathBuf,
    remote: &Arc<Host>,
    window: &str,
    choices: BTreeMap<Port, bool>,
) -> IdeResult<Connected> {
    let mut ready = prepared.connect(local, data, remote, window).await?;
    for (port, forward) in choices {
        if !forward {
            ready.tunnels.remove(&port);
        } else if !ready.tunnels.contains_key(&port) {
            match ready.transport.forward(&port).await {
                Ok(tunnel) => {
                    ready.tunnels.insert(port, tunnel);
                }
                Err(e) => tracing::warn!("port {} is not forwarded again: {}", port.label(), e.message),
            }
        }
    }
    Ok(ready)
}
