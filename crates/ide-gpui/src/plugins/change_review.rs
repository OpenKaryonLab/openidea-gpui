//! A plugin's change review (`review = true` of `contributes.views`): the files it compares as a tree like the Commit
//! window's, with the diff of the selected one beneath, and the discussions it keeps on the lines of a diff.

use super::ui::{self, MenuEntry};
use super::view::{Line, lines_of};
use crate::backend::Backend;
use crate::ctxpop::{self, Row as MenuRow};
use crate::difftab::DiffTab;
use crate::difftab::review::{Poster, ReviewComment, ReviewPost, ReviewThread};
use crate::git::commit::tool;
use crate::icons;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use futures::future::Either;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::DiffSide;
use gpui_kit::component::resizable::{ResizableState, resizable_panel, v_resizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use ide_plugin::review::{ReviewFile, ReviewModel, ReviewReply, ReviewRequest, ReviewStatus, ReviewTarget};
use ide_plugin::{DiffPosition, DiffReview, DiffReviewAction, FileDiff, ReviewSide, ViewEvent, ViewTreeItem};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;

pub(super) fn side(side: ReviewSide) -> DiffSide {
    match side {
        ReviewSide::Left => DiffSide::Original,
        ReviewSide::Right => DiffSide::Modified,
    }
}

/// The plugin's threads as those of the diff of `path`; `ids` numbers its thread ids for as long as the tab lives.
fn threads(review: &DiffReview, path: &str, ids: &mut Vec<String>) -> Vec<ReviewThread> {
    let mut number = |id: &String| match ids.iter().position(|i| i == id) {
        Some(at) => at as u64,
        None => {
            ids.push(id.clone());
            ids.len() as u64 - 1
        }
    };
    let comment = |(i, c): (usize, &ide_plugin::ReviewComment)| ReviewComment {
        id: i as u64,
        author: c.author.clone(),
        body: c.body.clone(),
        created_at: c.date.clone(),
    };
    review
        .threads
        .iter()
        .map(|t| ReviewThread {
            id: number(&t.id),
            path: path.to_owned(),
            line: Some(t.end + 1),
            original_line: Some(t.end + 1),
            side: side(t.side),
            start: Some(t.start + 1),
            comments: t.comments.iter().enumerate().map(comment).collect(),
            can_reply: t.can_reply,
            can_resolve: t.can_resolve,
            resolved: t.resolved,
        })
        .collect()
}

const DISCUSSION: &str = "plugin-review:";

impl Workspace {
    /// Opens a plugin's diff with the discussions on its lines, or shows the tab `session` has already; scrolled to
    /// `at`.
    pub(super) fn plugin_discussion(
        &mut self,
        session: &str,
        diff: &FileDiff,
        path: &str,
        review: &DiffReview,
        at: Option<DiffPosition>,
        cx: &mut Context<Self>,
    ) -> Entity<DiffTab> {
        let key = format!("{DISCUSSION}{session}");
        let known = self.editors().read(cx).extra(&key).and_then(|v| v.downcast::<DiffTab>().ok());
        let (name, sides, labels) = super::content::diff_parts(diff, path);
        let title = diff.title.clone().unwrap_or_else(|| name.clone());
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab =
            known.unwrap_or_else(|| cx.new(|cx| DiffTab::texts(git, weak, PathBuf::from(&name), sides, labels, cx)));
        let shown = tab.clone();
        self.editors().clone().update(cx, |a, cx| {
            a.open_extra(&key, title, "diff", |_| shown.into(), cx);
        });
        let ids = self.review_ids.entry(session.to_owned()).or_default().clone();
        let rel = tab.read(cx).name().to_owned();
        let list = threads(review, &rel, &mut ids.borrow_mut());
        if tab.read(cx).review().is_some() {
            tab.update(cx, |t, cx| t.set_review_threads(list, cx));
        } else {
            let post = self.discussion_poster(session.to_owned(), ids, tab.downgrade());
            tab.update(cx, |t, cx| {
                t.set_folded(false, cx);
                t.set_review(list, post, cx);
            });
            let session = session.to_owned();
            cx.observe_release(&tab, move |this, _, cx| this.close_discussion(session, cx)).detach();
        }
        tab.update(cx, |t, cx| t.set_can_comment(review.can_comment, cx));
        if let Some(at) = at {
            tab.update(cx, |t, cx| t.show_line(side(at.side), at.line as usize + 1, cx));
        }
        tab
    }

    /// Sends what the user does in a discussion to the plugin, whose answer replaces all of it.
    fn discussion_poster(&self, session: String, ids: Rc<RefCell<Vec<String>>>, tab: WeakEntity<DiffTab>) -> Poster {
        let backend = self.backend().clone();
        Rc::new(move |post, cx| {
            let thread = |id: u64| ids.borrow()[id as usize].clone();
            let action = match post {
                ReviewPost::Reply { to, body } => DiffReviewAction::Reply { thread: thread(to), body },
                ReviewPost::Resolve { thread: id, resolved } => {
                    DiffReviewAction::SetResolved { thread: thread(id), resolved }
                }
                ReviewPost::New { start, line, side, body, .. } => DiffReviewAction::Comment {
                    side: if side == DiffSide::Original { ReviewSide::Left } else { ReviewSide::Right },
                    start: start - 1,
                    end: line - 1,
                    body,
                },
            };
            let Some(plugins) = backend.plugins() else {
                return Task::ready(Err(IdeError::not_found("the plugins are off")));
            };
            let session = session.clone();
            let task = backend.call_trusted(cx, move |_, w| async move {
                ide_host::plugins::commands::plugin_diff_review_action(&plugins, &w, session, action).await
            });
            let (ids, tab) = (ids.clone(), tab.clone());
            cx.spawn(async move |cx| {
                let review = task.await?;
                tab.update(cx, |t, cx| {
                    let list = threads(&review, t.name(), &mut ids.borrow_mut());
                    t.set_review_threads(list, cx);
                    t.set_can_comment(review.can_comment, cx);
                })
                .ok();
                Ok(())
            })
        })
    }

    fn close_discussion(&mut self, session: String, cx: &mut Context<Self>) {
        self.review_ids.remove(&session);
        release(&self.backend().clone(), session, cx);
    }
}

/// Tells the plugin that nobody looks at the discussion any more.
fn release(backend: &Backend, session: String, cx: &mut App) {
    let Some(plugins) = backend.plugins() else { return };
    backend
        .call_trusted(cx, move |_, w| async move {
            ide_host::plugins::commands::plugin_close_diff_review(&plugins, &w, session)
        })
        .detach();
}

/// What the user did, one after the other: the plugin keeps the state of the review.
enum Step {
    /// Does this, then asks for the rows again.
    Refresh(Option<ReviewRequest>, u64),
    Select(String),
    /// Opens the diff of a row in the editor; as a preview when it was only selected.
    Activate(ReviewTarget, bool, u64),
}

enum Mounted {
    No,
    Yes(String),
    /// The plugin has no review here: the view is an ordinary one.
    Fallback,
}

enum Preview {
    None,
    Loading,
    Text(String),
    Diff(Entity<DiffTab>),
}

pub struct ChangeReview {
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    plugin: String,
    view: String,
    /// Selecting a file opens its diff in the editor unless the preview is on.
    in_editor: bool,
    mount: Mounted,
    model: Option<ReviewModel>,
    lines: Vec<Line>,
    files: HashMap<String, ReviewFile>,
    selected: Option<String>,
    preview_on: bool,
    preview: Preview,
    error: Option<String>,
    refreshing: bool,
    /// Counts refreshes and selections: an answer to an earlier one is dropped.
    refresh: u64,
    generation: u64,
    steps: VecDeque<Step>,
    running: bool,
    /// The diffs opened from here with the comparison each shows, for Select Opened File.
    opened: Vec<(WeakEntity<DiffTab>, String)>,
    /// The discussion tab that is only a preview; the next one takes its place.
    preview_tab: Option<(String, WeakEntity<DiffTab>)>,
    popup: Option<(Point<Pixels>, Popup)>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    split: Entity<ResizableState>,
    _release: Subscription,
}

enum Popup {
    Options,
    Item(String, Vec<MenuEntry>),
}

type Reply = IdeResult<ReviewReply>;

impl ChangeReview {
    pub fn new(
        backend: Backend,
        workspace: WeakEntity<Workspace>,
        (plugin, view): (String, String),
        in_editor: bool,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let release = cx.on_release(|this, cx| {
            if let Mounted::Yes(mount) = std::mem::replace(&mut this.mount, Mounted::No) {
                this.call(mount, ReviewRequest::Close, cx).detach();
            }
        });
        let mut this = Self {
            backend,
            workspace,
            plugin,
            view,
            in_editor,
            mount: Mounted::No,
            model: None,
            lines: Vec::new(),
            files: HashMap::new(),
            selected: None,
            preview_on: !in_editor,
            preview: Preview::None,
            error: None,
            refreshing: false,
            refresh: 0,
            generation: 0,
            steps: VecDeque::new(),
            running: false,
            opened: Vec::new(),
            preview_tab: None,
            popup: None,
            focus,
            scroll: UniformListScrollHandle::new(),
            split: cx.new(|_| ResizableState::default()),
            _release: release,
        };
        this.reload(None, cx);
        this
    }

    pub fn is_of(&self, plugin: &str, view: &str) -> bool {
        self.plugin == plugin && self.view == view
    }

    pub fn is_fallback(&self) -> bool {
        matches!(self.mount, Mounted::Fallback)
    }

    /// The rows on screen, indented.
    pub fn labels(&self) -> Vec<String> {
        self.lines.iter().map(|l| format!("{}{}", "  ".repeat(l.depth), l.label)).collect()
    }

    pub fn model(&self) -> Option<&ReviewModel> {
        self.model.as_ref()
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The diff shown beneath the files.
    pub fn preview(&self) -> Option<&Entity<DiffTab>> {
        match &self.preview {
            Preview::Diff(tab) => Some(tab),
            _ => None,
        }
    }

    fn call(&self, mount: String, request: ReviewRequest, cx: &mut App) -> Task<Reply> {
        let Some(plugins) = self.backend.plugins() else {
            return Task::ready(Err(IdeError::not_found("the plugins are off")));
        };
        let (plugin, view) = (self.plugin.clone(), self.view.clone());
        self.backend.call_trusted(cx, move |host, w| async move {
            ide_host::plugins::views::plugin_review(&host, &plugins, &w, plugin, view, mount, request).await
        })
    }

    /// The plugin's review of this window, opened first when there is none; `None` for a plugin without one.
    async fn mounted(this: &WeakEntity<Self>, cx: &mut AsyncApp) -> IdeResult<Option<String>> {
        let gone = |_| IdeError::cancelled();
        let open = this
            .update(cx, |this, cx| match &this.mount {
                Mounted::Yes(mount) => Either::Left(Some(mount.clone())),
                Mounted::Fallback => Either::Left(None),
                Mounted::No => Either::Right(this.call(String::new(), ReviewRequest::Open, cx)),
            })
            .map_err(gone)?;
        let open = match open {
            Either::Left(known) => return Ok(known),
            Either::Right(open) => open,
        };
        let mount = match open.await? {
            ReviewReply::Mounted(mount) => Some(mount),
            ReviewReply::Fallback => None,
            _ => return Err(unexpected()),
        };
        this.update(cx, |this, cx| {
            this.mount = mount.clone().map_or(Mounted::Fallback, Mounted::Yes);
            cx.notify();
        })
        .map_err(gone)?;
        Ok(mount)
    }

    async fn ask(this: &WeakEntity<Self>, request: ReviewRequest, cx: &mut AsyncApp) -> Reply {
        let Some(mount) = Self::mounted(this, cx).await? else { return Ok(ReviewReply::Fallback) };
        let task = this.update(cx, |this, cx| this.call(mount, request, cx)).map_err(|_| IdeError::cancelled())?;
        task.await
    }

    async fn render_rows(this: &WeakEntity<Self>, action: Option<ReviewRequest>, cx: &mut AsyncApp) -> Reply {
        if let Some(action) = action {
            Self::ask(this, action, cx).await?;
        }
        match Self::ask(this, ReviewRequest::Render, cx).await {
            // The plugin was started again and knows this review no more.
            Err(e) if e.kind == ErrorKind::OutOfSync => {
                this.update(cx, |this, _| this.mount = Mounted::No).map_err(|_| IdeError::cancelled())?;
                Self::ask(this, ReviewRequest::Render, cx).await
            }
            reply => reply,
        }
    }

    fn invalidate(&mut self) {
        self.generation += 1;
        self.preview = Preview::None;
        self.error = None;
    }

    /// Asks for the rows, after telling the plugin what the user did.
    pub fn reload(&mut self, action: Option<ReviewRequest>, cx: &mut Context<Self>) {
        self.invalidate();
        self.refresh += 1;
        self.refreshing = true;
        self.steps.push_back(Step::Refresh(action, self.refresh));
        self.run(cx);
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let Some(step) = self.steps.pop_front() else { return };
        self.running = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            match step {
                Step::Refresh(action, id) => {
                    let located = match &action {
                        Some(ReviewRequest::Locate(key)) => Some(key.clone()),
                        _ => None,
                    };
                    let reply = Self::render_rows(&this, action, cx).await;
                    this.update(cx, |this, cx| {
                        if this.refresh == id {
                            this.refreshing = false;
                            this.take(reply, located, cx);
                        }
                    })
                    .ok();
                }
                Step::Select(key) => {
                    let result = Self::ask(&this, ReviewRequest::Tree(ViewEvent::Select { key }), cx).await;
                    this.update(cx, |this, _| this.fail(result.err(), generation)).ok();
                }
                Step::Activate(target, preview, wanted) => {
                    let fresh = this
                        .update(cx, |this, cx| {
                            this.generation == wanted && !(this.in_editor && this.show_opened(&target, preview, cx))
                        })
                        .unwrap_or(false);
                    if fresh {
                        let reply = Self::ask(&this, ReviewRequest::Activate(target.clone()), cx).await;
                        this.update(cx, |this, cx| this.show(reply, target, preview, wanted, cx)).ok();
                    }
                }
            }
            this.update(cx, |this, cx| {
                this.running = false;
                this.run(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fail(&mut self, error: Option<IdeError>, generation: u64) {
        if let Some(e) = error.filter(|_| self.generation == generation) {
            self.error = Some(e.message);
        }
    }

    fn take(&mut self, reply: Reply, located: Option<String>, cx: &mut Context<Self>) {
        let model = match reply {
            Ok(ReviewReply::Model(model)) => model,
            Ok(ReviewReply::Fallback) => return,
            Ok(_) => return self.error = Some(unexpected().message),
            Err(e) => return self.error = Some(e.message),
        };
        let items: Vec<ViewTreeItem> = model.rows.iter().map(|r| r.item.clone()).collect();
        self.lines = lines_of(&items);
        self.files = model.rows.iter().filter_map(|r| Some((r.item.key.clone(), r.file.clone()?))).collect();
        self.model = Some(model);
        if !items.iter().any(|i| Some(&i.key) == self.selected.as_ref()) {
            self.selected = None;
        }
        if let Some(wanted) = located {
            let Some(key) = self.files.iter().find(|(_, f)| f.comparison_key == wanted).map(|(k, _)| k.clone()) else {
                self.error = Some(crate::locale::text("File not found").into());
                return;
            };
            if let Some(at) = self.lines.iter().position(|l| l.key == key) {
                self.scroll.scroll_to_item(at, ScrollStrategy::Center);
            }
            self.selected = Some(key);
        }
        self.load_preview(cx);
    }

    fn target(&self, key: &str) -> Option<ReviewTarget> {
        let file = self.files.get(key)?;
        Some(ReviewTarget { row_key: key.to_owned(), comparison_key: file.comparison_key.clone() })
    }

    /// Reads the diff of the selected file. It waits for no other request, nor does one for it.
    fn load_preview(&mut self, cx: &mut Context<Self>) {
        let target = self.selected.as_deref().and_then(|key| self.target(key));
        let (Some(target), true, false) = (target, self.preview_on, self.refreshing) else { return };
        let Mounted::Yes(mount) = &self.mount else { return };
        let name = self.files[&target.row_key].name.clone();
        self.preview = Preview::Loading;
        let generation = self.generation;
        let task = self.call(mount.clone(), ReviewRequest::Preview(target), cx);
        cx.spawn(async move |this, cx| {
            let reply = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation || !this.preview_on {
                    return;
                }
                this.preview = match reply {
                    Ok(ReviewReply::Message(text)) => Preview::Text(text),
                    Ok(ReviewReply::Diff(diff)) => match this.embedded(&diff, &name, cx) {
                        Some(tab) => Preview::Diff(tab),
                        None => return,
                    },
                    Ok(_) => Preview::Text(unexpected().message),
                    Err(e) => Preview::Text(e.message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn embedded(&self, diff: &FileDiff, name: &str, cx: &mut Context<Self>) -> Option<Entity<DiffTab>> {
        let (name, sides, labels) = super::content::diff_parts(diff, name);
        let weak = self.workspace.clone();
        let git = weak.update(cx, |w, cx| w.git(cx)).ok()?;
        Some(cx.new(|cx| {
            let mut tab = DiffTab::texts(git, weak, PathBuf::from(name), sides, labels, cx);
            tab.embed(cx);
            tab
        }))
    }

    /// Brings the diff of `target` that is open already to the front, with the discussion being written in it.
    fn show_opened(&mut self, target: &ReviewTarget, preview: bool, cx: &mut Context<Self>) -> bool {
        self.opened.retain(|(tab, _)| tab.upgrade().is_some());
        let Some(tab) =
            self.opened.iter().find(|(_, key)| *key == target.comparison_key).and_then(|(t, _)| t.upgrade())
        else {
            return false;
        };
        if !preview && self.preview_tab.as_ref().is_some_and(|(_, t)| *t == tab.downgrade()) {
            self.preview_tab = None;
        }
        let Some(ws) = self.workspace.upgrade() else { return false };
        ws.read(cx).editors().clone().update(cx, |a, cx| {
            let own = a.view_tabs().into_iter().find(|t| t.view.entity_id() == tab.entity_id());
            if let Some(own) = own {
                a.open_extra(&own.key, own.title, "diff", |_| tab.into(), cx);
                true
            } else if a.diff_tab().is_some_and(|(shown, _)| shown == tab) {
                a.open_diff(tab, cx);
                true
            } else {
                false
            }
        })
    }

    /// Opens in the editor what the plugin answered an activation with.
    fn show(&mut self, reply: Reply, target: ReviewTarget, preview: bool, wanted: u64, cx: &mut Context<Self>) {
        let current = self.generation == wanted;
        let ws = self.workspace.upgrade();
        let tab = match (reply, ws) {
            (Ok(ReviewReply::Discussion { session, .. }), _) if !current => {
                return release(&self.backend, session, cx);
            }
            (Ok(ReviewReply::Discussion { session, diff, path, review, at }), Some(ws)) => {
                let tab = ws.update(cx, |w, cx| w.plugin_discussion(&session, &diff, &path, &review, at, cx));
                let key = format!("{DISCUSSION}{session}");
                if preview {
                    let old = self.preview_tab.replace((key.clone(), tab.downgrade()));
                    if let Some((old, before)) = old
                        && old != key
                        && !before.upgrade().is_some_and(|t| t.read(cx).has_unsent_comment(cx))
                    {
                        let editors = ws.read(cx).editors().clone();
                        editors.update(cx, |a, cx| a.close_view(&old, cx));
                    }
                }
                tab
            }
            (Ok(ReviewReply::Opened { diff, name }), Some(ws)) if current => {
                let name = name.or_else(|| self.files.get(&target.row_key).map(|f| f.name.clone())).unwrap_or_default();
                ws.update(cx, |w, cx| w.plugin_diff(&diff, &name, None, cx))
            }
            (Err(e), _) => return self.fail(Some(e), wanted),
            _ => return,
        };
        self.opened.retain(|(t, _)| t.upgrade().is_some_and(|t| t != tab));
        self.opened.push((tab.downgrade(), target.comparison_key));
    }

    pub fn select(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.refreshing || self.selected.as_deref() == Some(key) {
            return;
        }
        self.invalidate();
        self.selected = Some(key.to_owned());
        self.steps.push_back(Step::Select(key.to_owned()));
        self.load_preview(cx);
        self.run(cx);
        if self.in_editor && !self.preview_on {
            self.activate(key, true, cx);
        }
        cx.notify();
    }

    /// Opens the diff of file `key` in the editor.
    pub fn activate(&mut self, key: &str, preview: bool, cx: &mut Context<Self>) {
        let Some(target) = self.target(key).filter(|_| !self.refreshing) else { return };
        self.error = None;
        self.steps.push_back(Step::Activate(target, preview, self.generation));
        self.run(cx);
    }

    fn fold(&mut self, key: &str, open: bool, cx: &mut Context<Self>) {
        let key = key.to_owned();
        let event = if open { ViewEvent::Expand { key } } else { ViewEvent::Collapse { key } };
        self.reload(Some(ReviewRequest::Tree(event)), cx);
    }

    /// Preview Diff: the diff of the selected file is shown beneath the files.
    pub fn set_preview(&mut self, on: bool, cx: &mut Context<Self>) {
        self.preview_on = on;
        self.preview = Preview::None;
        self.load_preview(cx);
        cx.notify();
    }

    pub fn previews(&self) -> bool {
        self.preview_on
    }

    /// Select Opened File: the row of the diff in front of the editor.
    pub fn locate(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.upgrade() else { return };
        let area = ws.read(cx).editors().read(cx);
        let front = match area.front_view() {
            Some(key) => area.extra(&key).map(|v| v.entity_id()),
            None => area.diff_tab().filter(|(_, front)| *front).map(|(t, _)| t.entity_id()),
        };
        let key = self.opened.iter().find(|(t, _)| Some(t.entity_id()) == front).map(|(_, key)| key.clone());
        if let Some(key) = key {
            self.reload(Some(ReviewRequest::Locate(key)), cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let at = self.selected.as_ref().and_then(|s| self.lines.iter().position(|l| &l.key == s));
        let line = at.map(|i| self.lines[i].clone());
        match (key, line) {
            ("up" | "down", _) if !self.lines.is_empty() => {
                let next = match at {
                    None => 0,
                    Some(i) if key == "up" => i.saturating_sub(1),
                    Some(i) => (i + 1).min(self.lines.len() - 1),
                };
                self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
                self.select(&self.lines[next].key.clone(), cx);
            }
            ("enter", Some(Line { key, open: Some(open), .. })) => self.fold(&key, !open, cx),
            ("enter", Some(line)) => self.activate(&line.key, false, cx),
            ("right", Some(Line { key, open: Some(false), .. })) => self.fold(&key, true, cx),
            ("left", Some(Line { key, open: Some(true), .. })) => self.fold(&key, false, cx),
            ("left", Some(Line { parent: Some(parent), .. })) => self.select(&parent, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn open_menu(&mut self, key: String, at: Point<Pixels>, cx: &mut Context<Self>) {
        let list = ui::view_item_menu(&self.plugin, &self.view, &key, &self.backend, cx);
        if !list.is_empty() {
            self.popup = Some((at, Popup::Item(key, list)));
            cx.notify();
        }
    }

    fn popup_rows(&self) -> Vec<MenuRow> {
        match &self.popup {
            Some((_, Popup::Options)) => vec![
                MenuRow::item(0, "Group By Directory").active(self.model.as_ref().is_some_and(|m| m.directory)),
                MenuRow::Sep,
                MenuRow::item(1, "Show Diff Preview").active(self.preview_on),
            ],
            Some((_, Popup::Item(_, list))) => ui::rows(list, 0),
            None => Vec::new(),
        }
    }

    fn pick(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        match self.popup.take() {
            Some((_, Popup::Options)) if id == 0 => {
                let on = !self.model.as_ref().is_some_and(|m| m.directory);
                self.reload(Some(ReviewRequest::GroupByDirectory(on)), cx);
            }
            Some((_, Popup::Options)) => self.set_preview(!self.preview_on, cx),
            Some((_, Popup::Item(key, list))) => {
                if let Some(e) = list.get(id) {
                    window.dispatch_action(Box::new(e.action(Some(key), &[])), cx);
                }
            }
            None => {}
        }
    }

    fn row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Line { key, label, icon, detail, depth, open, .. } = self.lines[i].clone();
        let file = self.files.get(&key);
        let selected = self.selected.as_ref() == Some(&key);
        let colour = file.map(|f| match f.status {
            ReviewStatus::Added => p.vcs_added,
            ReviewStatus::Deleted => p.vcs_deleted,
            ReviewStatus::Untracked => p.vcs_untracked,
            ReviewStatus::Conflicted => p.vcs_conflict,
            ReviewStatus::Modified | ReviewStatus::Renamed | ReviewStatus::Copied | ReviewStatus::TypeChanged => {
                p.vcs_modified
            }
        });
        let picture = match (file, icon) {
            (Some(_), _) => Some(icons::file_icon(&label, metrics::ICON, cx)),
            (None, Some(icon)) if icons::known(&icon) => Some(icons::icon(&icon, metrics::ICON, cx)),
            _ => None,
        };
        let tip = file.map(|f| f.name.clone());
        let (selector, fold_selector) = (format!("change-review-row-{key}"), format!("change-review-fold-{key}"));
        let (click, menu, fold) = (key.clone(), key.clone(), key);
        let arrow = open.map(|open| if open { "chevron-down" } else { "chevron-right" });
        div()
            .id(("change-review-row", i))
            .debug_selector(move || selector.clone())
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .when_some(tip, |d, tip| d.tooltip(theme::tooltip(tip)))
            .child(
                div()
                    .id(("change-review-fold", i))
                    .debug_selector(move || fold_selector.clone())
                    .size(px(14.))
                    .flex_none()
                    .children(arrow.map(|a| icons::icon_tinted(a, px(12.), Some(p.fg_muted), cx)))
                    .when_some(open, |d, open| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.fold(&fold, !open, cx);
                            cx.stop_propagation();
                        }))
                    }),
            )
            .children(picture)
            .child(div().flex_none().when_some(colour, |d, c| d.text_color(c)).child(label))
            .children(detail.map(|t| {
                div().flex_1().min_w_0().truncate().text_color(p.fg_muted).text_size(metrics::fs_small()).child(t)
            }))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                match (e.click_count() >= 2, open) {
                    (true, Some(open)) => this.fold(&click, !open, cx),
                    (true, None) => this.activate(&click, false, cx),
                    _ => this.select(&click, cx),
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.selected = Some(menu.clone());
                    this.open_menu(menu.clone(), e.position, cx);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn toolbar(&self, model: &ReviewModel, cx: &mut Context<Self>) -> Div {
        let own = model.toolbar.iter().enumerate().map(|(i, b)| {
            let id = b.id.clone();
            let press = cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.reload(Some(ReviewRequest::Tree(ViewEvent::Button { id: id.clone() })), cx)
            });
            super::view::button(i, b, press, cx)
        });
        let own: Vec<_> = own.collect();
        div()
            .flex_none()
            .min_h(px(28.))
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .children(own)
            .child(tool("change-review-options", "eye", "View Options", self.popup.is_some(), cx).on_click(
                cx.listener(|this, e: &ClickEvent, _, cx| {
                    this.popup = Some((e.position(), Popup::Options));
                    cx.notify();
                }),
            ))
            .child(
                tool("change-review-preview", "editor-preview", "Preview Diff", self.preview_on, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.set_preview(!this.preview_on, cx))),
            )
            .child(
                tool("change-review-locate", "locate", "Select Opened File", false, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.locate(cx))),
            )
            .child(div().flex_1())
            .child(
                tool("change-review-expand-all", "expand-all", "Expand All", false, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(Some(ReviewRequest::ExpandAll), cx))),
            )
            .child(
                tool("change-review-collapse-all", "collapse-all", "Collapse All", false, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(Some(ReviewRequest::CollapseAll), cx))),
            )
    }

    fn preview_view(&self, cx: &App) -> AnyElement {
        let p = theme::palette(cx);
        let note = |text: SharedString| {
            div()
                .size_full()
                .p(px(12.))
                .text_color(p.fg_muted)
                .debug_selector(|| "change-review-note".into())
                .child(text)
                .into_any_element()
        };
        match &self.preview {
            Preview::Diff(tab) => tab.clone().into_any_element(),
            Preview::Text(text) => note(text.clone().into()),
            Preview::Loading => note(crate::locale::text("Loading\u{2026}")),
            Preview::None => note(crate::locale::text("Select a file to preview its diff")),
        }
    }

    fn menu_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.popup.as_ref()?.0;
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "change-review-menu",
                at,
                &self.popup_rows(),
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, window, cx| panel.update(cx, |p, cx| p.pick(id, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.popup = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }
}

fn unexpected() -> IdeError {
    IdeError::internal(crate::locale::text("The plugin returned an unexpected response.").to_string())
}

impl Render for ChangeReview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .text_size(metrics::fs_ui())
            .text_color(p.fg);
        let error = self.error.clone().map(|e| {
            div()
                .flex_none()
                .p(px(8.))
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .text_color(p.danger)
                .children(
                    self.model
                        .is_none()
                        .then(|| div().child(crate::locale::text("The plugin could not show this view"))),
                )
                .child(div().whitespace_normal().child(e))
                .when(self.model.is_none(), |d| {
                    d.child(
                        Button::new("change-review-retry")
                            .small()
                            .ghost()
                            .label(crate::locale::text("Retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.reload(None, cx))),
                    )
                })
        });
        let Some(model) = self.model.clone() else {
            let loading = self.error.is_none().then(|| crate::locale::text("Loading\u{2026}"));
            return root
                .children(error)
                .children(loading.map(|t| div().p(px(12.)).text_color(p.fg_muted).child(t)))
                .into_any_element();
        };
        let toolbar = self.toolbar(&model, cx);
        let list = uniform_list(
            "change-review-rows",
            self.lines.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.filter(|i| *i < this.lines.len()).map(|i| this.row(i, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .px(px(4.));
        let content = if self.preview_on {
            v_resizable("change-review-split")
                .with_state(&self.split)
                .child(resizable_panel().size_range(px(80.)..px(4000.)).child(list))
                .child(
                    resizable_panel()
                        .size_range(px(80.)..px(4000.))
                        .child(div().size_full().border_t_1().border_color(p.border).child(self.preview_view(cx))),
                )
                .into_any_element()
        } else {
            list.into_any_element()
        };
        let status = model.status.map(|s| {
            div()
                .flex_none()
                .h(metrics::row())
                .flex()
                .items_center()
                .px(px(8.))
                .text_color(p.fg_muted)
                .text_size(metrics::fs_small())
                .child(s)
        });
        root.child(toolbar)
            .children(error)
            .child(div().flex_1().min_h_0().child(content))
            .children(status)
            .children(self.menu_view(cx))
            .into_any_element()
    }
}
