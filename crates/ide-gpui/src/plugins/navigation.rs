//! Background indexing for plugins with `documentIndexers`: an opened project's files are found once, then edits and
//! changes on disk hand over only the paths they touch. Go to Declaration, usages and gutter icons read the indexes.

use crate::backend::{Backend, BackendEvent};
use gpui_kit::*;
use ide_core::{IdeError, IdeEvent, IpcPath, RequestId};
use ide_host::plugins::PluginEvent;
use ide_host::plugins::index_ops as ops;
use ide_host::plugins::navigation::IndexedFiles;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const BATCH: usize = 128;
/// The first index of a large project comes in many batches: the icons follow once they pause.
const REFRESH: Duration = Duration::from_millis(100);
/// Waits after a plugin crashed on a file the first and second time; the third stops the indexing.
const CRASH_RETRY: [Duration; 2] = [Duration::from_secs(15), Duration::from_secs(60)];

pub enum NavigationEvent {
    /// Files have new indexes: an icon in any other file may lead there.
    Indexed,
    /// A problem worth telling, once.
    Told(String),
}

/// What decides the indexes: the project, whether it is trusted, and the plugins that index with what they declare.
type Key = (Option<PathBuf>, bool, Vec<String>);

pub struct Navigation {
    backend: Backend,
    key: Key,
    files: Option<IndexedFiles>,
    known: HashSet<PathBuf>,
    first: BTreeSet<PathBuf>,
    queue: BTreeSet<PathBuf>,
    /// The whole project's files are in `known`.
    complete: bool,
    crashes: usize,
    told: bool,
    request: Option<RequestId>,
    discovery: Option<Task<()>>,
    work: Option<Task<()>>,
    retry: Option<Task<()>>,
}

impl EventEmitter<NavigationEvent> for Navigation {}

/// The indexing of every window, by window.
#[derive(Default)]
struct Windows(HashMap<Arc<str>, WeakEntity<Navigation>>);

impl Global for Windows {}

/// The text of the open file `path` changed in the window of `backend`, and the host has it.
pub fn edited(backend: &Backend, path: &Path, cx: &mut App) {
    let of = cx.try_global::<Windows>().and_then(|w| w.0.get(&backend.window)?.upgrade());
    if let Some(navigation) = of {
        navigation.update(cx, |n, cx| n.edited(path, cx));
    }
}

impl Navigation {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let me = cx.weak_entity();
        let windows = &mut cx.default_global::<Windows>().0;
        windows.retain(|_, n| n.upgrade().is_some());
        windows.insert(backend.window.clone(), me);
        Self {
            backend,
            key: Default::default(),
            files: None,
            known: HashSet::new(),
            first: BTreeSet::new(),
            queue: BTreeSet::new(),
            complete: false,
            crashes: 0,
            told: false,
            request: None,
            discovery: None,
            work: None,
            retry: None,
        }
    }

    /// Starts over when the project, its trust or the indexing plugins changed.
    pub fn sync(&mut self, trusted: bool, cx: &mut Context<Self>) {
        let list = self.backend.plugins().map(|p| p.list(self.backend.plugin_project().as_deref()).plugins);
        let indexers = list.unwrap_or_default().into_iter().filter(|p| {
            use ide_host::plugins::PluginStatus::{Active, Inactive};
            matches!(p.status, Active | Inactive) && p.contributions.iter().any(|c| c.point == "documentIndexers")
        });
        let key = (
            self.backend.plugin_project(),
            trusted,
            indexers.map(|p| format!("{}:{}", p.id, p.version)).collect::<Vec<_>>(),
        );
        if key != self.key {
            self.key = key;
            (self.crashes, self.told) = (0, false);
            self.reset(cx);
        }
    }

    fn ready(&self) -> bool {
        self.key.0.is_some() && self.key.1 && !self.key.2.is_empty() && self.retry.is_none()
    }

    /// Whether a plugin indexes `path`.
    pub fn indexes(&self, path: &Path) -> bool {
        self.files.as_ref().is_some_and(|f| f.matches(path))
    }

    fn clear(&mut self) {
        if let Some(id) = self.request.take() {
            self.backend.host.cancel_request(id);
        }
        (self.work, self.discovery, self.retry) = (None, None, None);
        self.known.clear();
        self.first.clear();
        self.queue.clear();
        self.complete = false;
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.clear();
        self.files = None;
        self.discover(cx);
    }

    /// The host dropped the indexes. While a batch ran, a plugin crashed on it: the next try waits.
    fn dropped(&mut self, cx: &mut Context<Self>) {
        let crashed = self.request.is_some();
        self.clear();
        if !crashed {
            return self.discover(cx);
        }
        let wait = CRASH_RETRY.get(self.crashes).copied();
        self.crashes += 1;
        if wait.is_none() {
            self.tell(crate::locale::text("a plugin keeps crashing on a file").to_string(), cx);
        }
        self.retry = Some(cx.spawn(async move |this, cx| {
            let Some(wait) = wait else { return std::future::pending().await };
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.retry = None;
                this.discover(cx);
            })
            .ok();
        }));
    }

    fn tell(&mut self, why: String, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.told, true) {
            let text = crate::locale::message("Plugin navigation indexing is incomplete: {why}", "why", &why);
            cx.emit(NavigationEvent::Told(text));
        }
    }

    /// Finds the project's files the plugins index; again when the project's own index has all of them.
    fn discover(&mut self, cx: &mut Context<Self>) {
        let (true, Some(plugins)) = (self.ready(), self.backend.plugins()) else { return };
        let root = self.key.0.clone().unwrap_or_default();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let files = plugins.navigation_files(&root);
            Ok((files, ops::plugin_navigation_files(&host, &plugins, &w).await?))
        });
        self.discovery = Some(cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                this.discovery = None;
                match found {
                    Ok((files, found)) => {
                        this.files = Some(files);
                        this.complete |= !found.indexing;
                        let count = found.paths.len();
                        let fresh: Vec<_> = found.paths.into_iter().map(IpcPath::into_path_buf).collect();
                        let fresh = fresh.into_iter().filter(|p| this.known.insert(p.clone())).collect::<Vec<_>>();
                        this.queue.extend(fresh);
                        if found.truncated {
                            let why = crate::locale::messages(
                                "only {count} of {total} files are indexed. Mark folders you don't need as Excluded",
                                &[("count", &count.to_string()), ("total", &found.total.to_string())],
                            );
                            this.tell(why, cx);
                        }
                        this.flush(cx);
                    }
                    Err(e) => this.tell(e.message, cx),
                }
            })
            .ok();
        }));
    }

    /// The text of an open `path` changed, and the host has it.
    pub fn edited(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.indexes(path) {
            self.queue.remove(path);
            self.first.insert(path.to_path_buf());
            self.flush(cx);
        }
    }

    pub fn on_backend(&mut self, event: &BackendEvent, cx: &mut Context<Self>) {
        match event {
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
                let paths = created.iter().chain(modified).chain(removed).map(|p| p.to_path_buf());
                let paths: Vec<_> = paths.filter(|p| self.indexes(p)).collect();
                self.queue.extend(paths);
                self.flush(cx);
            }
            BackendEvent::Ide(IdeEvent::IndexState { indexing: false, .. }) if !self.complete => self.discover(cx),
            BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => self.reset(cx),
            BackendEvent::Plugin(event) if matches!(**event, PluginEvent::DocumentIndexesChanged) => self.dropped(cx),
            _ => {}
        }
    }

    /// Indexes the waiting files, a batch after another.
    fn flush(&mut self, cx: &mut Context<Self>) {
        if self.request.is_some() || !self.ready() || (self.first.is_empty() && self.queue.is_empty()) {
            return;
        }
        let Some(plugins) = self.backend.plugins() else { return };
        let mut paths = Vec::new();
        while paths.len() < BATCH
            && let Some(path) = self.first.pop_first().or_else(|| self.queue.pop_first())
        {
            paths.push(path);
        }
        let id = RequestId::next();
        self.request = Some(id);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::plugin_navigation_index(&host, &plugins, &w, paths, id).await
        });
        self.work = Some(cx.spawn(async move |this, cx| {
            let done: Result<(), IdeError> = task.await;
            if done.is_err() {
                // A crash drops the indexes: that event comes first and ends this work.
                cx.background_executor().timer(Duration::from_millis(100)).await;
            }
            this.update(cx, |this, cx| {
                this.request = None;
                match done {
                    Ok(()) => cx.emit(NavigationEvent::Indexed),
                    Err(e) => this.tell(e.message, cx),
                }
                if this.first.is_empty() && this.queue.is_empty() && this.complete {
                    this.crashes = 0;
                }
                this.flush(cx);
            })
            .ok();
        }));
    }
}

impl crate::workspace::Workspace {
    pub(crate) fn on_navigation(&mut self, event: &NavigationEvent, cx: &mut Context<Self>) {
        match event {
            NavigationEvent::Indexed => {
                let navigation = self.plugin_navigation().clone();
                for view in self.editors().read(cx).views() {
                    if navigation.read(cx).indexes(&view.read(cx).path) {
                        view.update(cx, |v, cx| super::markers::from_indexes(v, REFRESH, cx));
                    }
                }
            }
            NavigationEvent::Told(text) => self.notify(crate::prompt::Level::Warning, text.clone(), cx),
        }
    }
}
