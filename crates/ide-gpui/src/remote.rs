//! A remote window owns its connection and never opens its project in the local host.

mod client;
mod container;
mod ssh;
mod transport;
mod view;

use crate::backend::Backend;
use client::{Event, RemoteBackend};
use futures::StreamExt as _;
use gpui_kit::component::input::{EditorState, InputState};
use gpui_kit::*;
use ide_core::IdeResult;
use ide_vfs::FileEntry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use transport::{Connected, Port, Prepared, Target, Transport, Tunnel};

pub fn open(cx: &mut App) {
    open_window(None, cx)
}

pub fn reopen_container(folder: std::path::PathBuf, cx: &mut App) {
    open_window(Some(Target::Container(folder)), cx);
}

fn open_window(start: Option<Target>, cx: &mut App) {
    if let Err(e) = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
        cx.new(|cx| {
            let mut this = RemoteWindow::new(window, cx);
            if let Some(target) = start {
                this.target = Some(target.clone());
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

struct Document {
    path: String,
    original: String,
    // A network interruption can lose a save acknowledgement after the write reached disk.
    attempted: Option<String>,
    recovered: Option<(u64, ide_core::DocId)>,
    editor: Entity<EditorState>,
}

struct Live {
    server: Arc<RemoteBackend>,
    session: Transport,
    tunnels: BTreeMap<Port, Tunnel>,
}

struct RemoteWindow {
    local: Backend,
    host: Entity<InputState>,
    path: Entity<InputState>,
    secret: Entity<InputState>,
    password: bool,
    reauthenticate: bool,
    hosts: BTreeSet<String>,
    folders: Vec<String>,
    pending_key: Option<(Target, Action)>,
    pending_trust: Option<(Target, Prepared)>,
    busy: bool,
    status: String,
    target: Option<Target>,
    live: Option<Live>,
    generation: u64,
    location: Option<String>,
    retries: usize,
    taken_over: bool,
    folder: String,
    files: Vec<FileEntry>,
    document: Option<Document>,
    show_ports: bool,
    ports: BTreeSet<Port>,
    // A window is bound to one trusted location. Keep its explicit choices across reconnects.
    port_choices: BTreeMap<Port, bool>,
    confirm_discard: bool,
}

impl RemoteWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let local = Backend::for_window(cx);
        let mut hosts: BTreeSet<_> = local.host.ssh.configs().iter().map(|c| c.label()).collect();
        if let Some(config) = &local.host.ssh.files().config
            && let Ok(text) = std::fs::read_to_string(config)
        {
            hosts.extend(ssh::aliases(&text));
        }
        window.set_window_title("Remote Development");
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |this, cx| {
                if !this.dirty(cx) {
                    return true;
                }
                this.confirm_discard = true;
                cx.notify();
                false
            })
            .unwrap_or(true)
        });
        cx.on_release(|this, cx| this.local.close_window(cx)).detach();
        let host = cx.new(|cx| InputState::new(window, cx).placeholder("user@host or SSH alias"));
        cx.subscribe_in(&host, window, |this, _, event: &gpui_kit::component::input::InputEvent, window, cx| {
            if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                this.secret.update(cx, |s, cx| s.set_value("", window, cx));
                this.folders.clear();
                cx.notify();
            }
        })
        .detach();
        Self {
            local,
            host,
            path: cx.new(|cx| InputState::new(window, cx).default_value("~")),
            secret: cx.new(|cx| InputState::new(window, cx).masked(true)),
            hosts,
            password: false,
            reauthenticate: false,
            folders: Vec::new(),
            pending_key: None,
            pending_trust: None,
            busy: false,
            status: String::new(),
            target: None,
            live: None,
            generation: 0,
            location: None,
            retries: 0,
            taken_over: false,
            folder: String::new(),
            files: Vec::new(),
            document: None,
            show_ports: false,
            ports: BTreeSet::new(),
            port_choices: BTreeMap::new(),
            confirm_discard: false,
        }
    }

    fn dirty(&self, cx: &App) -> bool {
        self.document.as_ref().is_some_and(|doc| {
            doc.attempted.is_some() || doc.recovered.is_some() || *doc.editor.read(cx).text() != doc.original
        })
    }

    fn change_auth(&mut self, password: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.password != password {
            self.secret.update(cx, |s, cx| s.set_value("", window, cx));
            self.password = password;
            cx.notify();
        }
    }

    /// Serialize foreground actions. A reply from a dropped connection cannot update its successor.
    fn wait<T: 'static>(
        &mut self,
        task: Task<IdeResult<T>>,
        then: impl FnOnce(&mut Self, IdeResult<T>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        let generation = self.generation;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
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
        self.status = format!("Connecting to {}…", target.label());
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
                Err(e) if e.kind == ide_core::error::ErrorKind::PermissionDenied && matches!(target, Target::Ssh(_)) => {
                    // A rejected credential must not be retried on the automatic backoff timer.
                    this.secret.update(cx, |s, cx| s.set_value("", window, cx));
                    if ssh::credential_error(&e) && let Some(Target::Ssh(saved)) = &mut this.target {
                        saved.replace_secret(String::new());
                        this.reauthenticate = true;
                        this.status.push_str(" Enter a new credential and reconnect.");
                    }
                }
                Err(_) => this.retry(window, cx),
                Ok(Response::Test(message)) => this.status = message,
                Ok(Response::Browse(folders)) => {
                    this.status = "Select a folder, then browse again or connect.".into();
                    this.folders = folders;
                }
                Ok(Response::Connect(prepared)) => {
                    if this.location.as_ref().is_some_and(|old| old != &prepared.location) {
                        this.status =
                            "The remote project location changed. Open a new remote window to connect.".into();
                        return;
                    }
                    if matches!(this.local.host.trust.remote_decision(&prepared.location), Ok(Some(true))) {
                        this.connect(target, prepared, window, cx);
                    } else {
                        this.status=match &target {
                            Target::Ssh(_)=>format!("Trust {} on {}? Opening a project may run code on this host.", prepared.root,target.label()),
                            Target::Container(_)=>format!("Reopen {} in its development container? Building the container can run project commands on this computer.",prepared.root),
                        };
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
            Ok(()) => self.status = "Project not opened.".into(),
        }
        cx.notify();
    }

    fn connect(&mut self, target: Target, prepared: Prepared, window: &mut Window, cx: &mut Context<Self>) {
        self.status = "Starting the remote server…".into();
        let location = prepared.location.clone();
        let data = self.local.dirs.data.clone();
        let choices = self.port_choices.clone();
        let task = self.local.call(cx, move |host, _| async move {
            let mut ready = prepared.connect(&host, data).await?;
            let mut failed = Vec::new();
            for (port, forward) in choices {
                if !forward {
                    ready.tunnels.remove(&port);
                } else if !ready.tunnels.contains_key(&port) {
                    ready.server.authorize()?;
                    match ready.session.forward(&port).await {
                        Ok(tunnel) => {
                            ready.tunnels.insert(port, tunnel);
                        }
                        Err(_) => failed.push(port.label()),
                    }
                }
            }
            Ok((ready, failed))
        });
        self.wait(
            task,
            move |this, result, window, cx| {
                let Ok((Connected { server, session, mut events, tunnels }, failed)) = result else {
                    return this.retry(window, cx);
                };
                this.generation += 1;
                let generation = this.generation;
                this.taken_over = false;
                this.reauthenticate = false;
                this.retries = 0;
                this.status = format!("Connected to {}", target.label());
                if !failed.is_empty() {
                    this.status.push_str(&format!(". Could not forward {}", failed.join(", ")));
                }
                window.set_window_title(&format!("{} [{}]", server.root, target.label()));
                this.target = Some(target);
                this.secret.update(cx, |s, cx| s.set_value("", window, cx));
                let folder = if this.folder.is_empty() { server.root.clone() } else { this.folder.clone() };
                this.location = Some(location);
                this.ports = this.port_choices.keys().cloned().collect();
                this.show_ports |= !tunnels.is_empty();
                this.live = Some(Live { server, session, tunnels });
                this.read_folder(folder, window, cx);
                cx.spawn_in(window, async move |this, cx| {
                    while let Some(event) = events.next().await {
                        if this
                            .update_in(cx, |this, window, cx| {
                                if this.generation != generation {
                                    return false;
                                }
                                match event {
                                    Event::TakenOver => {
                                        this.taken_over = true;
                                        this.status = "Another window took over this session.".into();
                                    }
                                    Event::Closed => {
                                        this.generation += 1;
                                        let ended = this.live.take();
                                        this.busy = false;
                                        if !this.taken_over {
                                            this.status = "Connection lost.".into();
                                            if let Some(Live { session: Transport::Container(container), .. }) = ended {
                                                let check = this.local.call(cx, move |_, _| async move {
                                                    Ok(tokio::task::spawn_blocking(move || container.oom())
                                                        .await
                                                        .ok()
                                                        .flatten())
                                                });
                                                this.wait(
                                                    check,
                                                    |this, result, window, cx| {
                                                        if let Ok(Some(reason)) = result {
                                                            this.status = reason;
                                                        } else {
                                                            this.retry(window, cx);
                                                        }
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            } else {
                                                this.retry(window, cx);
                                            }
                                        }
                                    }
                                    Event::Modified if !this.busy => this.read_folder(this.folder.clone(), window, cx),
                                    Event::Modified => {}
                                    Event::Notice(message) => this.status = message,
                                }
                                cx.notify();
                                true
                            })
                            .ok()
                            != Some(true)
                        {
                            break;
                        }
                    }
                })
                .detach();
            },
            window,
            cx,
        );
    }

    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.location.is_none() || self.taken_over || self.reauthenticate {
            return;
        }
        let Some(delay) = [2, 5, 15].get(self.retries).copied() else { return };
        self.retries += 1;
        self.status.push_str(&format!(" Reconnecting in {delay} s…"));
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(delay)).await;
            this.update_in(cx, |this, window, cx| {
                if this.generation == generation && !this.busy && this.live.is_none() {
                    this.reconnect(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.reauthenticate
            && let Some(Target::Ssh(target)) = &mut self.target
        {
            target.replace_secret(self.secret.read(cx).value().to_string());
            self.secret.update(cx, |s, cx| s.set_value("", window, cx));
            self.reauthenticate = false;
        }
        if let Some(target) = self.target.clone() {
            self.generation += 1;
            self.attempt(target, Action::Connect, window, cx);
        }
    }

    fn read_folder(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        if self.busy {
            return;
        }
        let server = live.server.clone();
        let task = self.local.call(cx, move |_, _| async move { Ok((server.files(&folder).await?, folder)) });
        self.wait(
            task,
            |this, result, _, _| {
                if let Ok((files, folder)) = result {
                    this.files = files;
                    this.folder = folder;
                }
            },
            window,
            cx,
        );
    }

    fn may_replace_document(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dirty(cx) {
            self.status = "Save the current file or discard your draft first.".into();
            self.confirm_discard = true;
            cx.notify();
            return false;
        }
        true
    }

    fn read_document(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.may_replace_document(cx) {
            return;
        }
        let Some(live) = &self.live else { return };
        let server = live.server.clone();
        let task = self.local.call(cx, move |_, _| async move { server.document(&path).await.map(|doc| (path, doc)) });
        self.wait(
            task,
            |this, result, window, cx| {
                let Ok((path, doc)) = result else { return };
                if doc.too_large || doc.read_only {
                    this.status = "This file is too large or read-only.".into();
                    return;
                }
                this.show_document(path, doc.text, &doc.language.0, doc.dirty.then_some(doc.id), window, cx);
            },
            window,
            cx,
        );
    }

    fn show_document(
        &mut self,
        path: String,
        text: String,
        language: &str,
        recovered: Option<ide_core::DocId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The old editor remains usable while the remote read is in flight.
        if !self.may_replace_document(cx) {
            return;
        }
        let grammar = crate::syntax::grammar_of(&self.local.host, language);
        let editor =
            cx.new(|cx| EditorState::new(window, cx).line_number(true).language(grammar).default_value(text.clone()));
        self.status = path.clone();
        self.document = Some(Document {
            path,
            original: text,
            editor,
            attempted: None,
            recovered: recovered.map(|id| (self.generation, id)),
        });
        self.confirm_discard = false;
    }

    fn release_recovered(&mut self, cx: &mut Context<Self>) {
        let Some((generation, id)) = self.document.as_mut().and_then(|doc| doc.recovered.take()) else { return };
        if generation == self.generation
            && let Some(live) = &self.live
        {
            let server = live.server.clone();
            self.local.call(cx, move |_, _| async move { server.release(id).await }).detach();
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(live), Some(doc)) = (&self.live, &mut self.document) else { return };
        if self.busy {
            return;
        }
        let server = live.server.clone();
        let (path, original, text) = (doc.path.clone(), doc.original.clone(), doc.editor.read(cx).text().to_string());
        let prior = doc.attempted.replace(text.clone());
        let task = self
            .local
            .call(cx, move |_, _| async move { server.save(&path, &original, prior.as_deref(), &text).await });
        self.wait(
            task,
            |this, result, _, cx| {
                if let (Some(doc), Ok(saved)) = (&mut this.document, result) {
                    doc.original = saved.text;
                    doc.attempted = None;
                    this.status = format!("Saved {}", doc.path);
                    this.confirm_discard = false;
                    this.release_recovered(cx);
                }
            },
            window,
            cx,
        );
    }

    fn list_ports(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        if self.busy {
            return;
        }
        self.show_ports = true;
        let session = live.session.clone();
        let server = live.server.clone();
        let task = self.local.call(cx, move |_, _| async move {
            server.authorize()?;
            session.listeners().await
        });
        self.wait(
            task,
            |this, result, _, _| {
                if let Ok(ports) = result {
                    this.ports = ports;
                }
            },
            window,
            cx,
        );
    }

    fn forward(&mut self, port: Port, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else { return };
        if self.busy {
            return;
        }
        if live.tunnels.remove(&port).is_some() {
            self.ports.insert(port.clone());
            self.port_choices.insert(port, false);
            cx.notify();
            return;
        }
        let session = live.session.clone();
        let server = live.server.clone();
        let remote = port.clone();
        let task = self.local.call(cx, move |_, _| async move {
            server.authorize()?;
            session.forward(&remote).await
        });
        self.wait(
            task,
            move |this, result, _, _| {
                if let (Some(live), Ok(tunnel)) = (&mut this.live, result) {
                    this.port_choices.insert(port.clone(), true);
                    live.tunnels.insert(port, tunnel);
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
    fn changing_auth_clears_input_and_a_delayed_read_preserves_new_edits(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            Backend::init(cx, crate::backend::Dirs::under(tmp.path())).unwrap();
            crate::theme::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let remote = cx.new(|cx| RemoteWindow::new(window, cx));
                remote.update(cx, |this, cx| {
                    for password in [true, false] {
                        this.secret.update(cx, |s, cx| s.set_value("private", window, cx));
                        this.change_auth(password, window, cx);
                        assert!(this.secret.read(cx).value().is_empty());
                    }
                    this.show_document("/a".into(), String::new(), "text", None, window, cx);
                    assert!(this.may_replace_document(cx));
                    // While a reply is missing, reverting to the original text can itself
                    // be an unsaved edit. Do not silently drop it on close or on a read.
                    this.document.as_mut().unwrap().attempted = Some("sent".into());
                    assert!(!this.may_replace_document(cx));
                    this.document.as_mut().unwrap().attempted = None;
                    this.confirm_discard = false;
                    let editor = this.document.as_ref().unwrap().editor.clone();
                    editor.update(cx, |s, cx| s.insert("typed while waiting", window, cx));
                    this.show_document("/b".into(), "other".into(), "text", None, window, cx);
                    let doc = this.document.as_ref().unwrap();
                    assert_eq!(doc.path, "/a");
                    assert_eq!(doc.editor.read(cx).text().to_string(), "typed while waiting");
                    assert!(this.confirm_discard);
                });
                remote
            })
            .unwrap();
        });
    }

    #[gpui_kit::test]
    fn quitting_with_an_unsaved_remote_draft_asks_before_the_app_quits(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let quit = std::rc::Rc::new(std::cell::Cell::new(false));
        let remote = cx.update(|cx| {
            gpui_kit::init(cx);
            Backend::init(cx, crate::backend::Dirs::under(tmp.path())).unwrap();
            crate::theme::init(cx);
            let seen = quit.clone();
            crate::workspace::Workspace::on_quit(cx, move |_| seen.set(true));
            let mut remote = None;
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                let view = cx.new(|cx| RemoteWindow::new(window, cx));
                view.update(cx, |this, cx| {
                    this.show_document("/srv/app/main.rs".into(), "fn main() {}\n".into(), "rust", None, window, cx);
                    let editor = this.document.as_ref().unwrap().editor.clone();
                    editor.update(cx, |s, cx| s.insert("// draft\n", window, cx));
                    assert!(this.dirty(cx));
                });
                remote = Some(view.clone());
                view
            })
            .unwrap();
            remote.unwrap()
        });
        cx.update(crate::workspace::Workspace::quit);
        cx.run_until_parked();
        let asked = remote.read_with(cx, |this, _| this.confirm_discard);
        assert!(
            !quit.get() && asked,
            "Quit with an unsaved remote draft: quit ran = {}, the remote window asked = {asked}",
            quit.get()
        );
    }
}
