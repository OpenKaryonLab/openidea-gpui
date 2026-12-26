//! What happens in the window, told to the plugins that asked for it: files opened, saved and edited, the caret,
//! actions, problems, folders of the Project view.

use crate::workspace::Workspace;
use gpui_kit::*;
use ide_core::Pos;
use ide_host::plugins::EventKind;
use ide_plugin::{
    ActionPerformed, ActionSource, CaretMoved, DocumentChanged, DocumentTextChange, InputMode,
    ProblemsChangedPathsEvent, WorkbenchEvent,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Batches go out at most this often; the host batches again per plugin.
const BATCH: Duration = Duration::from_millis(500);
/// A caret event does not wait for the batch, so labels follow the caret.
const CARET: Duration = Duration::from_millis(120);
/// The caret rests after this long.
const SETTLE: Duration = Duration::from_millis(600);
/// Changed problems of more files than this are told as "read all of them".
const MAX_PROBLEM_PATHS: usize = 256;

#[derive(Default)]
pub struct Events {
    /// The kinds some plugin asked for; nothing else is collected.
    wanted: BTreeSet<EventKind>,
    queue: Vec<WorkbenchEvent>,
    /// The flush on its way, and whether it is the early one of a caret event.
    flush: Option<(bool, Task<()>)>,
    settle: Option<Task<()>>,
    open: BTreeSet<PathBuf>,
    active: Option<PathBuf>,
    caret: Option<(PathBuf, Pos)>,
    mode: Option<(PathBuf, String)>,
    watch: Option<(EntityId, Subscription)>,
    expanded: BTreeSet<PathBuf>,
    /// The kinds are being read; another change asks again after.
    refresh: Option<Task<()>>,
}

impl Events {
    fn wants(&self, kind: EventKind) -> bool {
        self.wanted.contains(&kind)
    }

    /// Adds `event`; only the last position of a caret counts, and problems changed once.
    fn push(&mut self, event: WorkbenchEvent) {
        if let WorkbenchEvent::CaretMoved(new) = &event {
            self.queue.retain(|e| !matches!(e, WorkbenchEvent::CaretMoved(old) if old.path == new.path));
        }
        if matches!(event, WorkbenchEvent::ProblemsChanged) {
            self.queue.retain(|e| !matches!(e, WorkbenchEvent::ProblemsChanged));
        }
        if let WorkbenchEvent::ProblemsChangedPaths(new) = &event {
            let queued = self.queue.iter_mut().find_map(|e| match e {
                WorkbenchEvent::ProblemsChangedPaths(p) => Some(p),
                _ => None,
            });
            if let Some(old) = queued {
                for path in &new.paths {
                    if !old.full && !old.paths.contains(path) {
                        old.paths.push(path.clone());
                    }
                }
                if new.full || old.paths.len() > MAX_PROBLEM_PATHS {
                    (old.paths, old.full) = (Vec::new(), true);
                }
                return;
            }
        }
        self.queue.push(event);
    }
}

/// Tells plugins that a reload of the `tool` build ended.
pub(crate) fn build_synced(workspace: &WeakEntity<Workspace>, tool: &str, ok: bool, cx: &mut App) {
    let event = WorkbenchEvent::BuildSynced { tool: tool.into(), ok };
    workspace.update(cx, |w, cx| w.post_plugin_event(event, cx)).ok();
}

/// Tells plugins which classes the JVMs of the window's Java debug sessions reloaded, one event for each session.
pub(crate) fn classes_redefined(
    workspace: &WeakEntity<Workspace>,
    sessions: Vec<ide_plugin::JavaClassesRedefined>,
    cx: &mut App,
) {
    let post = |w: &mut Workspace, cx: &mut Context<Workspace>| {
        for session in sessions {
            w.post_plugin_event(WorkbenchEvent::JavaClassesRedefined(session), cx);
        }
    };
    workspace.update(cx, post).ok();
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Workspace {
    /// Reads which events plugins ask for. A plugin that just subscribed learns the settings and the open folders.
    pub(crate) fn refresh_plugin_events(&mut self, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let kinds = cx.background_spawn(async move { plugins.event_kinds() });
        self.plugin_events.refresh = Some(cx.spawn(async move |this, cx| {
            let kinds = kinds.await;
            this.update(cx, |this, cx| {
                this.plugin_events.wanted = kinds;
                this.post_plugin_event(WorkbenchEvent::SettingsChanged(Vec::new()), cx);
                this.plugin_events.expanded.clear();
                this.track_plugin_tree(cx);
                this.track_plugin_editors(cx);
            })
            .ok();
        }));
    }

    pub(crate) fn plugin_problems_changed(&mut self, path: &Path, cx: &mut Context<Self>) {
        let change = ProblemsChangedPathsEvent { paths: vec![text(path)], full: false };
        self.post_plugin_event(WorkbenchEvent::ProblemsChangedPaths(change), cx);
    }

    pub(crate) fn post_plugin_event(&mut self, event: WorkbenchEvent, cx: &mut Context<Self>) {
        if !self.plugin_events.wants(event.kind()) || !self.project().is_some_and(|p| p.trusted) {
            return;
        }
        let early = matches!(event, WorkbenchEvent::CaretMoved(_));
        // A plugin that switches the input method has to hear of a Vim mode before the next key.
        let now = matches!(event, WorkbenchEvent::ProjectTreeExpanded(_) | WorkbenchEvent::InputModeChanged(_));
        self.plugin_events.push(event);
        if now {
            return self.flush_plugin_events(cx);
        }
        if self.plugin_events.flush.as_ref().is_some_and(|(caret, _)| *caret || !early) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(if early { CARET } else { BATCH }).await;
            this.update(cx, |this, cx| this.flush_plugin_events(cx)).ok();
        });
        self.plugin_events.flush = Some((early, task));
    }

    fn flush_plugin_events(&mut self, cx: &mut Context<Self>) {
        self.plugin_events.flush = None;
        let events = std::mem::take(&mut self.plugin_events.queue);
        let Some(plugins) = self.backend.plugins().filter(|_| !events.is_empty()) else { return };
        let editor = self.plugin_editor(cx);
        self.backend
            .call_trusted(cx, move |_, w| async move {
                ide_host::plugins::commands::plugin_post_events(&plugins, &w, events, editor).await;
                Ok(())
            })
            .detach();
    }

    /// The tabs changed or another one came to the front: files opened and closed, the focused editor.
    pub(crate) fn track_plugin_editors(&mut self, cx: &mut Context<Self>) {
        let area = self.editors.read(cx);
        let active = area.active().cloned();
        let open: BTreeSet<PathBuf> = area.tabs().iter().map(|v| v.read(cx).path.clone()).collect();
        let before = std::mem::replace(&mut self.plugin_events.open, open.clone());
        for path in before.difference(&open) {
            self.post_plugin_event(WorkbenchEvent::FileClosed(text(path)), cx);
        }
        for path in open.difference(&before) {
            self.post_plugin_event(WorkbenchEvent::FileOpened(text(path)), cx);
        }
        let path = active.as_ref().map(|v| v.read(cx).path.clone());
        if path != self.plugin_events.active {
            self.plugin_events.active = path.clone();
            self.plugin_events.settle = None;
            self.plugin_events.queue.retain(|e| !matches!(e, WorkbenchEvent::CaretMoved(_)));
            if let Some(plugins) = self.backend.plugins() {
                let (path, editor) = (path.as_deref().map(text), self.plugin_editor(cx));
                self.backend
                    .call_trusted(cx, move |_, w| async move {
                        ide_host::plugins::commands::plugin_set_active_file(&plugins, &w, path, editor).await;
                        Ok(())
                    })
                    .detach();
            }
        }
        match active {
            Some(view) => {
                let state = view.read(cx).state.clone();
                if self.plugin_events.watch.as_ref().is_none_or(|(id, _)| *id != state.entity_id()) {
                    let sub = cx.observe(&state, |this, _, cx| this.track_plugin_caret(cx));
                    self.plugin_events.watch = Some((state.entity_id(), sub));
                }
                self.track_plugin_caret(cx);
            }
            None => self.plugin_events.watch = None,
        }
    }

    fn track_plugin_caret(&mut self, cx: &mut Context<Self>) {
        let (caret, modes) =
            (self.plugin_events.wants(EventKind::CaretMoved), self.plugin_events.wants(EventKind::InputModeChanged));
        if !caret && !modes {
            return;
        }
        let Some(view) = self.editors.read(cx).active().cloned() else { return };
        let view = view.read(cx);
        let path = view.path.clone();
        if modes && let Some(mode) = crate::vim::mode(cx) {
            use crate::vim::engine::Mode;
            let (name, sub) = match mode {
                Mode::Normal => ("normal", None),
                Mode::Insert => ("insert", None),
                Mode::Visual => ("visual", None),
                Mode::VisualLine => ("visual", Some("linewise")),
            };
            let key = (path.clone(), format!("{name}/{}", sub.unwrap_or_default()));
            if self.plugin_events.mode.as_ref() != Some(&key) {
                self.plugin_events.mode = Some(key);
                let mode = InputMode { path: text(&path), mode: name.into(), sub: sub.map(Into::into) };
                self.post_plugin_event(WorkbenchEvent::InputModeChanged(mode), cx);
            }
        }
        if !caret {
            return;
        }
        let at = {
            let Some(view) = self.editors.read(cx).active() else { return };
            let s = view.read(cx).state.read(cx);
            crate::lsp::pos_at(s.text(), s.cursor())
        };
        let key = (path.clone(), at);
        if self.plugin_events.caret.as_ref() == Some(&key) {
            return;
        }
        self.plugin_events.caret = Some(key.clone());
        let event = move |settled| {
            WorkbenchEvent::CaretMoved(CaretMoved { path: text(&path), line: at.line, col: at.col, settled })
        };
        self.post_plugin_event(event(false), cx);
        self.plugin_events.settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |this, cx| {
                if this.plugin_events.caret.as_ref() == Some(&key) {
                    this.post_plugin_event(event(true), cx);
                }
            })
            .ok();
        }));
    }

    pub(crate) fn plugin_document_changed(
        &mut self,
        path: &Path,
        base: u32,
        version: u32,
        changes: &ide_core::ChangeSet,
        cx: &mut Context<Self>,
    ) {
        if !self.plugin_events.wants(EventKind::DocumentChanged) {
            return;
        }
        let changes = changes
            .changes
            .iter()
            .map(|c| DocumentTextChange { from: c.from, to: c.to, insert: c.insert.clone() })
            .collect();
        let change = DocumentChanged {
            path: text(path),
            project: None,
            base_version: base.into(),
            version: version.into(),
            changes,
        };
        self.post_plugin_event(WorkbenchEvent::DocumentChanged(change), cx);
    }

    /// Folders of the Project view whose contents just became visible.
    pub(crate) fn track_plugin_tree(&mut self, cx: &mut Context<Self>) {
        if !self.plugin_events.wants(EventKind::ProjectTreeExpanded) {
            return;
        }
        let expanded = self.tree().read(cx).open_folders();
        let new: Vec<String> = expanded.difference(&self.plugin_events.expanded).map(|p| text(p)).collect();
        self.plugin_events.expanded = expanded;
        if !new.is_empty() {
            self.post_plugin_event(WorkbenchEvent::ProjectTreeExpanded(new), cx);
        }
    }

    /// An action the user started with `shortcut`.
    pub(crate) fn plugin_action(&mut self, action: &dyn Action, shortcut: String, cx: &mut Context<Self>) {
        if !self.plugin_events.wants(EventKind::ActionPerformed) {
            return;
        }
        let name = action.name();
        let id = crate::keymap::keymap_actions()
            .into_iter()
            .find(|a| a.action.name() == name)
            .map_or_else(|| name.to_owned(), |a| a.id.to_owned());
        let event = ActionPerformed {
            action: id,
            title: crate::modes::title_of(name),
            source: ActionSource::Keyboard,
            shortcut: Some(shortcut),
        };
        self.post_plugin_event(WorkbenchEvent::ActionPerformed(event), cx);
    }
}
