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
use std::collections::{BTreeMap, BTreeSet, VecDeque};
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

/// The open remote windows, so that a quit asks about their drafts too.
#[derive(Default)]
struct Windows(Vec<(AnyWindowHandle, WeakEntity<RemoteWindow>)>);

impl Global for Windows {}

/// What a quit does once a window's draft is dealt with.
type QuitNext = Box<dyn FnOnce(&mut App)>;

fn live(cx: &App) -> Vec<(AnyWindowHandle, WeakEntity<RemoteWindow>)> {
    cx.try_global::<Windows>()
        .map(|w| w.0.iter().filter(|(_, r)| r.upgrade().is_some()).cloned().collect())
        .unwrap_or_default()
}

/// Whether a quit waits for a remote window's answer.
pub(crate) fn asking(cx: &App) -> bool {
    live(cx).iter().any(|(_, r)| r.read_with(cx, |r, _| r.quit.is_some()).unwrap_or(false))
}

/// Asks each remote window with an unsaved draft in turn, then runs `then`. Keep Editing ends the chain
/// and nothing is lost.
pub(crate) fn confirm_quit(then: fn(&mut App), cx: &mut App) {
    ask_next(live(cx).into(), then, cx)
}

fn ask_next(mut queue: VecDeque<(AnyWindowHandle, WeakEntity<RemoteWindow>)>, then: fn(&mut App), cx: &mut App) {
    while let Some((handle, remote)) = queue.pop_front() {
        if !remote.read_with(cx, |r, cx| r.dirty(cx)).unwrap_or(false) {
            continue;
        }
        handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                remote.update(cx, |r, cx| {
                    r.quit = Some(Box::new(move |cx| ask_next(queue, then, cx)));
                    r.confirm_discard = true;
                    cx.notify();
                })
            })
            .ok();
        return;
    }
    then(cx)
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
    /// The rest of a quit that waits for this window's draft.
    quit: Option<QuitNext>,
    /// Save was asked for while another request was running.
    save_queued: bool,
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
        let me = (window.window_handle(), cx.weak_entity());
        let windows = &mut cx.default_global::<Windows>().0;
        windows.retain(|(_, r)| r.upgrade().is_some());
        windows.push(me);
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
            quit: None,
            save_queued: false,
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
                if this.save_queued && !this.busy {
                    this.save(window, cx);
                }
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
        self.save_queued = false;
        self.document = Some(Document {
            path,
            original: text,
            editor,
            attempted: None,
            recovered: recovered.map(|id| (self.generation, id)),
        });
        self.keep_editing();
    }

    /// Dismisses the unsaved-draft question; a quit waiting for it is cancelled.
    fn keep_editing(&mut self) {
        self.confirm_discard = false;
        self.quit = None;
    }

    fn discard_draft(&mut self, cx: &mut Context<Self>) {
        self.release_recovered(cx);
        self.document = None;
        self.save_queued = false;
        self.confirm_discard = false;
        if let Some(next) = self.quit.take() {
            cx.defer(next);
        }
        cx.notify();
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
        self.save_queued = false;
        let (Some(live), Some(doc)) = (&self.live, &mut self.document) else { return };
        if self.busy {
            // Runs when the current request finishes, e.g. a refresh after a remote change.
            self.save_queued = true;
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
                    this.keep_editing();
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
    use std::cell::Cell;
    use std::rc::Rc;
    #[cfg(unix)]
    use std::time::Instant;

    fn open_remote(cx: &mut TestAppContext, data: &std::path::Path) -> (AnyWindowHandle, Entity<RemoteWindow>) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            Backend::init(cx, crate::backend::Dirs::under(data)).unwrap();
            crate::theme::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| RemoteWindow::new(window, cx)))
                .unwrap()
        })
    }

    fn draft(cx: &mut TestAppContext, handle: AnyWindowHandle, remote: &Entity<RemoteWindow>, path: &str, text: &str) {
        cx.update_window(handle, |_, window, cx| {
            remote.update(cx, |this, cx| {
                this.show_document(path.into(), text.into(), "text", None, window, cx);
                let editor = this.document.as_ref().unwrap().editor.clone();
                editor.update(cx, |s, cx| s.insert("draft ", window, cx));
                assert!(this.dirty(cx));
            })
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn quit_asks_about_a_remote_draft_and_keep_editing_keeps_it(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let (handle, remote) = open_remote(cx, tmp.path());
        let quits = Rc::new(Cell::new(0));
        let seen = quits.clone();
        cx.update(|cx| crate::workspace::Workspace::on_quit(cx, move |_| seen.set(seen.get() + 1)));
        draft(cx, handle, &remote, "/a", "text");

        cx.update(crate::workspace::Workspace::quit);
        cx.run_until_parked();
        assert_eq!(quits.get(), 0, "an unsaved remote draft stops the quit");
        assert!(remote.read_with(cx, |this, _| this.confirm_discard));
        assert!(cx.update(|cx| asking(cx)));
        cx.update(crate::workspace::Workspace::quit);
        cx.run_until_parked();
        assert_eq!(quits.get(), 0, "a second quit while the window asks does nothing");

        remote.update(cx, |this, _| this.keep_editing());
        cx.run_until_parked();
        assert_eq!(quits.get(), 0, "Keep Editing cancels the quit");
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
        remote.read_with(cx, |this, cx| {
            assert_eq!(this.document.as_ref().unwrap().editor.read(cx).text().to_string(), "draft text")
        });

        cx.update(crate::workspace::Workspace::quit);
        cx.run_until_parked();
        assert_eq!(quits.get(), 0);
        remote.update(cx, |this, cx| this.discard_draft(cx));
        cx.run_until_parked();
        assert_eq!(quits.get(), 1, "Discard Draft lets the quit go on");
    }

    #[gpui_kit::test]
    fn a_waiting_quit_can_discard_a_draft_while_a_request_runs(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let (handle, remote) = open_remote(cx, tmp.path());
        let quits = Rc::new(Cell::new(0));
        let seen = quits.clone();
        cx.update(|cx| crate::workspace::Workspace::on_quit(cx, move |_| seen.set(seen.get() + 1)));
        draft(cx, handle, &remote, "/a", "text");
        remote.update(cx, |this, _| {
            this.target = Some(Target::Container(tmp.path().into()));
            // A container build, for one, keeps the window busy for many minutes.
            this.busy = true;
        });

        cx.update(crate::workspace::Workspace::quit);
        let mut window = VisualTestContext::from_window(handle, cx);
        window.run_until_parked();
        let at = window.debug_bounds("remote-discard").expect("the draft question is shown").center();
        window.simulate_click(at, Modifiers::default());
        window.run_until_parked();
        assert_eq!(quits.get(), 1, "Discard Draft lets the quit go on");
    }

    /// A host as `openidea-server` runs it, under `base`; call it on a Tokio runtime.
    #[cfg(unix)]
    fn server_host(base: &std::path::Path) -> (Arc<ide_host::Host>, Arc<std::sync::OnceLock<ide_jsonrpc::Peer>>) {
        let slot = Arc::new(std::sync::OnceLock::new());
        let sink = slot.clone();
        let host = Arc::new(ide_host::Host::new(ide_host::HostConfig {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            local_data_dir: base.join("data"),
            languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Arc::default(),
            sink_for: Box::new(move |w| ide_host::rpc::event_sink(sink.clone(), Some(w.to_string()))),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        (host, slot)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_container_is_built_for_the_folder_as_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let opened = tmp.path().join("opened");
        std::os::unix::fs::symlink(&real, &opened).unwrap();
        let (host, _) = server_host(tmp.path());
        host.trust.inherit(&real).unwrap();
        let prepared = Target::Container(opened.clone()).prepare(&host).await.unwrap();
        // Not canonicalised: on Windows that would name `\\?\C:\…` to the Dev Containers CLI.
        assert_eq!(prepared.container_folder(), Some(opened.as_path()));
    }

    // The server host runs in this process, on this file system: Windows hosts are not supported, and a Windows
    // folder is no remote folder (`client::absolute`), as in the tests of `client.rs`.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_save_asked_for_during_a_request_runs_when_it_finishes(cx: &mut TestAppContext) {
        use ide_host::rpc;
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let file = project.join("note.txt");
        std::fs::write(&file, "text").unwrap();
        std::fs::create_dir(tmp.path().join("config")).unwrap();
        std::fs::write(tmp.path().join("config/settings.toml"), "[files]\nsyncOnFocus = false\n").unwrap();
        let root = project.canonicalize().unwrap().to_string_lossy().into_owned();
        let (handle, remote) = open_remote(cx, &tmp.path().join("local"));

        // The remote end is a host in this process, behind the same RPC boundary.
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let trust = remote.read_with(cx, |this, _| this.local.host.trust.clone());
        let location = "test-host:/project".to_owned();
        trust.decide_remote(&location, true).unwrap();
        let base = tmp.path().to_owned();
        let server = runtime.block_on({
            let root = root.clone();
            async move {
                let (host, slot) = server_host(&base);
                let (client, server) = tokio::io::duplex(1 << 20);
                let (sr, sw) = tokio::io::split(server);
                tokio::spawn(rpc::serve(host, rpc::Dispatcher::standard(), slot, sr, sw));
                let (cr, cw) = tokio::io::split(client);
                let (server, _) = RemoteBackend::open(
                    |handler| Ok(ide_jsonrpc::Peer::connect(cr, cw, handler)),
                    trust,
                    location,
                    root,
                )
                .await
                .unwrap();
                server
            }
        });

        let path = format!("{root}/note.txt");
        let release = cx
            .update_window(handle, |_, window, cx| {
                remote.update(cx, |this, cx| {
                    let session = Transport::Container(Arc::new(container::Container::for_test(&this.local.host)));
                    this.live = Some(Live { server, session, tunnels: BTreeMap::new() });
                    let (release, released) = futures::channel::oneshot::channel::<()>();
                    // E.g. the folder refresh after a change on the remote disk.
                    let request = cx.background_spawn(async move {
                        released.await.ok();
                        Ok(())
                    });
                    this.wait(request, |_, _, _, _| {}, window, cx);
                    release
                })
            })
            .unwrap();
        draft(cx, handle, &remote, &path, "text");
        cx.update_window(handle, |_, window, cx| remote.update(cx, |this, cx| this.save(window, cx))).unwrap();
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "text", "nothing is sent while a request runs");

        release.send(()).unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        // The file is written before the reply arrives.
        while std::fs::read_to_string(&file).unwrap() != "draft text"
            || remote.read_with(cx, |this, cx| this.busy || this.dirty(cx))
        {
            assert!(Instant::now() < end, "the save asked for while busy never ran");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        remote.read_with(cx, |this, _| assert_eq!(this.status, format!("Saved {path}")));
        cx.update_window(handle, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        runtime.shutdown_background();
    }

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
