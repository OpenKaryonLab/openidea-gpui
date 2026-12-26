//! The Commit tool window on the left: the changes as a tree of change lists and folders with a
//! checkbox per row, and the commit message box. The ticks only choose what a commit takes; the
//! index changes only from Stage and Unstage. With the staging area enabled, the two groups show
//! the index and working tree separately and Commit takes the index as-is.

use super::{CommitRequest, Git, GitEvent, RepoState, Staging, list_of, message};
use crate::ctxpop::{self, Row as MenuRow};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::vcs::commands::GitOperation;
use ide_vcs::{ChangeKind, ChangelistState, FileStatus};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const UNVERSIONED: &str = "unversioned";

actions!(commit, [CommitChanges, CommitAndPush, ToggleAmend, ShowHistory, ReformatMessage, CompleteMessage]);

/// Completions of the commit message shown at once.
const COMPLETIONS: usize = 8;

/// The list open at the cursor of the commit message.
struct Completion {
    query: message::Query,
    items: Vec<String>,
    /// `None` leaves Enter to the text, as for names offered while typing.
    active: Option<usize>,
    /// Ctrl+Space asked for it.
    asked: bool,
}

/// What Amend put in the message box.
struct Amended {
    filled: String,
    /// The draft it replaced.
    before: String,
    /// The repositories the message was loaded from.
    from: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    List { id: String, name: String, active: bool },
    Dir { name: String },
    File { path: PathBuf, rel: String },
}

/// Changed files dragged out of the list, for an agent's composer or the other half of the staging area.
#[derive(Clone)]
pub(crate) struct ChangesDrag {
    pub paths: Vec<PathBuf>,
    /// The half the row is in and the dragged files of that half.
    staged: Option<(Staging, Vec<PathBuf>)>,
    label: String,
}

impl Render for ChangesDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::tree::drag_label(&self.label, cx)
    }
}

/// One visible row of the changes tree with every file below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub staging: Staging,
    pub key: String,
    pub depth: usize,
    pub item: Item,
    pub files: Vec<PathBuf>,
    pub collapsed: bool,
}

/// The rows of the tree: one group per change list (an empty one only when it is not the default)
/// and the unversioned files; inside a group the files sit under their folder or flat.
pub fn build(
    changes: &[FileStatus],
    lists: &ChangelistState,
    by_dir: bool,
    collapsed: &HashSet<String>,
) -> Vec<TreeRow> {
    let mut groups: Vec<(String, Item, Vec<&FileStatus>)> = lists
        .lists
        .iter()
        .map(|l| {
            let own = changes
                .iter()
                .filter(|c| c.unstaged != Some(ChangeKind::Untracked) && list_of(lists, &c.rel_path) == l.id)
                .collect();
            (
                format!("list:{}", l.id),
                Item::List { id: l.id.clone(), name: l.name.clone(), active: l.id == lists.active },
                own,
            )
        })
        .collect();
    let untracked: Vec<_> = changes.iter().filter(|c| c.unstaged == Some(ChangeKind::Untracked)).collect();
    groups.push((
        format!("list:{UNVERSIONED}"),
        Item::List { id: UNVERSIONED.into(), name: "Unversioned Files".into(), active: false },
        untracked,
    ));
    groups.retain(|(_, item, files)| {
        !files.is_empty() || matches!(item, Item::List { id, .. } if id != UNVERSIONED && id != &lists.active)
    });
    tree_rows(groups.into_iter().map(|(k, i, f)| (k, i, f, Staging::All)), by_dir, collapsed)
}

/// A partially staged file belongs to both groups. Each row has its own key and opens its own diff.
fn staging_rows(changes: &[FileStatus], by_dir: bool, collapsed: &HashSet<String>) -> Vec<TreeRow> {
    let groups = [("Staged", Staging::Staged), ("Unstaged", Staging::Unstaged)].into_iter().map(|(name, side)| {
        let id = name.to_lowercase();
        let item = Item::List { id: id.clone(), name: name.into(), active: false };
        let files = changes
            .iter()
            .filter(|c| if side == Staging::Staged { c.staged.is_some() } else { c.unstaged.is_some() })
            .collect();
        (id, item, files, side)
    });
    tree_rows(groups, by_dir, collapsed)
}

fn tree_rows<'a>(
    groups: impl Iterator<Item = (String, Item, Vec<&'a FileStatus>, Staging)>,
    by_dir: bool,
    collapsed: &HashSet<String>,
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    for (key, item, mut files, staging) in groups {
        files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let closed = collapsed.contains(&key);
        rows.push(TreeRow {
            staging,
            key: key.clone(),
            depth: 0,
            item,
            files: files.iter().map(|f| f.path.0.clone()).collect(),
            collapsed: closed,
        });
        if closed {
            continue;
        }
        let file_row = |f: &FileStatus, depth| TreeRow {
            staging,
            key: if staging == Staging::All {
                format!("file:{}", f.path.0.display())
            } else {
                format!("{key}:file:{}", f.path.0.display())
            },
            depth,
            item: Item::File { path: f.path.0.clone(), rel: f.rel_path.clone() },
            files: vec![f.path.0.clone()],
            collapsed: false,
        };
        if !by_dir {
            rows.extend(files.iter().map(|f| file_row(f, 1)));
            continue;
        }
        let dir_of =
            |f: &FileStatus| Path::new(&f.rel_path).parent().map(|p| p.display().to_string()).unwrap_or_default();
        let mut dirs: Vec<(String, Vec<&FileStatus>)> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for f in &files {
            let dir = dir_of(f);
            if dir.is_empty() {
                continue;
            }
            let i = *at.entry(dir.clone()).or_insert_with(|| {
                dirs.push((dir, Vec::new()));
                dirs.len() - 1
            });
            dirs[i].1.push(f);
        }
        for (dir, inside) in dirs {
            let dir_key = format!("dir:{key}:{dir}");
            let closed = collapsed.contains(&dir_key);
            rows.push(TreeRow {
                staging,
                key: dir_key,
                depth: 1,
                item: Item::Dir { name: dir },
                files: inside.iter().map(|f| f.path.0.clone()).collect(),
                collapsed: closed,
            });
            if !closed {
                rows.extend(inside.into_iter().map(|f| file_row(f, 2)));
            }
        }
        rows.extend(files.iter().filter(|f| dir_of(f).is_empty()).map(|f| file_row(f, 1)));
    }
    rows
}

/// Whether a line of the body is over the limit, which Reformat Commit Message can fix.
fn long_body(text: &str, c: &ide_core::workflow_settings::CommitSettings) -> bool {
    let limit = c.body_limit as usize;
    c.limit_body && limit > 0 && text.lines().skip(1).any(|l| l.encode_utf16().count() > limit)
}

/// The commit-message inspections of Settings › Version Control › Commit that `text` fails; they
/// warn and do not block the commit.
pub fn message_problems(text: &str, c: &ide_core::workflow_settings::CommitSettings) -> Vec<String> {
    let mut found = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let Some(subject) = lines.first() else { return found };
    let len = |l: &str| l.encode_utf16().count();
    if c.limit_subject && c.subject_limit > 0 && len(subject) > c.subject_limit as usize {
        found.push(crate::locale::messages(
            "Subject is {length} characters long; the limit is {limit}",
            &[("length", &len(subject).to_string()), ("limit", &c.subject_limit.to_string())],
        ));
    }
    if c.blank_line_after_subject && lines.get(1).is_some_and(|l| !l.trim().is_empty()) {
        found.push(crate::locale::text("Leave a blank line between the subject and the body").to_string());
    }
    if c.limit_body && c.body_limit > 0 {
        let long: Vec<usize> = lines
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, l)| len(l) > c.body_limit as usize)
            .map(|(i, _)| i + 1)
            .collect();
        match long.as_slice() {
            [] => {}
            [one] => found.push(crate::locale::messages(
                "Line {line} is longer than {limit} characters",
                &[("line", &one.to_string()), ("limit", &c.body_limit.to_string())],
            )),
            more => found.push(crate::locale::messages(
                "{count} body lines are longer than {limit} characters",
                &[("count", &more.len().to_string()), ("limit", &c.body_limit.to_string())],
            )),
        }
    }
    found
}

pub(super) fn file_count(n: usize) -> String {
    if n == 1 {
        crate::locale::text("1 file").to_string()
    } else {
        crate::locale::message("{n} files", "n", &n.to_string())
    }
}

mod cmd {
    pub const SHOW_DIFF: usize = 1;
    pub const JUMP: usize = 2;
    pub const STAGE: usize = 3;
    pub const UNSTAGE: usize = 4;
    pub const ROLLBACK: usize = 5;
    pub const COPY_PATH: usize = 6;
    pub const COPY_NAME: usize = 7;
    pub const NEW_LIST: usize = 8;
    pub const RENAME: usize = 9;
    pub const SET_ACTIVE: usize = 10;
    pub const DELETE_LIST: usize = 11;
    pub const DELETE: usize = 12;
    pub const CREATE_PATCH: usize = 13;
    pub const ASSOCIATED_APP: usize = 14;
    pub const MOVE: usize = 100;
    /// The entries of plugins start here.
    pub const PLUGIN: usize = 1_000_000;
}

struct Menu {
    staging: Staging,
    at: Point<Pixels>,
    /// The list whose header was clicked.
    list: Option<String>,
    files: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitTab {
    Commit,
    Shelf,
    Stash,
}

pub struct CommitPanel {
    git: Entity<Git>,
    tab: CommitTab,
    shelf: Entity<super::ShelfPanel>,
    stash: Entity<super::StashPanel>,
    workspace: WeakEntity<Workspace>,
    message: Entity<TextareaState>,
    completion: Option<Completion>,
    /// Files committed while a diff tab showed their changes: it closes once they have none left.
    committed_diffs: Vec<PathBuf>,
    amend: bool,
    /// The message Amend filled in and the text it replaced.
    amended: Option<Amended>,
    sign_off: bool,
    /// The Sign-off default the panel last read from the settings.
    sign_off_setting: bool,
    /// The effective Version Control settings: message inspections and commit checks.
    settings: ide_core::workflow_settings::VcsSettings,
    hooks: bool,
    options_open: bool,
    history_open: bool,
    author: Entity<InputState>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    by_dir: bool,
    collapsed: HashSet<String>,
    checked: HashSet<PathBuf>,
    seen: HashSet<PathBuf>,
    rows: Vec<TreeRow>,
    built: Option<(u64, u64, bool, usize, usize)>,
    selected: Vec<String>,
    menu: Option<Menu>,
    view_menu: Option<Point<Pixels>>,
    preview: bool,
    /// Settings › Version Control › Commit: the Generate Commit Message with Agent button is shown.
    agent_button: bool,
    /// The commit message being generated by an agent.
    generating: Option<Generating>,
    generations: u64,
    _subscriptions: Vec<Subscription>,
}

/// A Generate Commit Message with Agent run: its number, and the token that stops its wait.
struct Generating {
    id: u64,
    cancel: ide_core::CancellationToken,
}

impl CommitPanel {
    fn sign_off_default(backend: &crate::backend::Backend) -> bool {
        backend.effective().vcs.git.sign_off
    }

    fn agent_button_shown(backend: &crate::backend::Backend) -> bool {
        backend.effective().vcs.commit.agent_button
    }

    pub fn new(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| TextareaState::new(window, cx).placeholder(crate::locale::text("Commit message")));
        let author = cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Author: Name <email>")));
        let backend = git.read(cx).backend().clone();
        let sign_off = Self::sign_off_default(&backend);
        let agent_button = Self::agent_button_shown(&backend);
        let subscriptions = vec![
            cx.observe(&git, |this, _, cx| {
                this.close_committed_diffs(cx);
                cx.notify()
            }),
            cx.subscribe_in(&message, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Typed(_) => this.complete(false, cx),
                InputEvent::Change if this.completion.is_some() => this.complete(false, cx),
                InputEvent::Blur => {
                    this.completion = None;
                    cx.notify();
                }
                InputEvent::Focus => this.git.update(cx, |g, cx| g.want_users(cx)),
                _ => {}
            }),
            // Settings › Version Control › Git: the Sign-off default follows the setting.
            cx.subscribe(&backend.events, |this, _, event: &crate::backend::BackendEvent, cx| {
                if let crate::backend::BackendEvent::Ide(ide_core::IdeEvent::SettingsChanged { .. }) = event {
                    let backend = this.git.read(cx).backend().clone();
                    let default = Self::sign_off_default(&backend);
                    // Only a change of the default itself resets the choice made for the pending commit.
                    if default != this.sign_off_setting {
                        (this.sign_off, this.sign_off_setting) = (default, default);
                    }
                    let settings = backend.effective().vcs;
                    if settings.git.staging_area != this.settings.git.staging_area {
                        this.built = None;
                        this.menu = None;
                        this.selected.clear();
                    }
                    this.settings = settings;
                    this.agent_button = Self::agent_button_shown(&backend);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&git, window, |this, _, event: &GitEvent, window, cx| match event {
                GitEvent::Committed => {
                    let shown =
                        this.workspace.read_with(cx, |w, cx| w.editors().read(cx).local_diffs(cx)).unwrap_or_default();
                    let changes = &this.git.read(cx).changes;
                    this.committed_diffs =
                        shown.into_iter().filter(|p| changes.iter().any(|c| c.path.0 == *p)).collect();
                    this.amend = false;
                    // The draft Amend replaced is not lost with the commit: it stays in the message history.
                    if let Some(draft) = this.amended.take().map(|a| a.before).filter(|d| !d.trim().is_empty()) {
                        this.git.update(cx, |g, _| g.remember(draft));
                    }
                    // Off, the message just committed stays for the next commit (IDEA's default).
                    if this.settings.commit.clear_initial_message {
                        this.message.update(cx, |m, cx| m.set_value("", window, cx));
                    }
                }
                GitEvent::MergeMessage(text) => {
                    if this.message.read(cx).value().trim().is_empty() {
                        this.message.update(cx, |m, cx| m.set_value(text.clone(), window, cx));
                    }
                }
                GitEvent::CommittedClean(_)
                | GitEvent::TextFilterCleared
                | GitEvent::Pushed(_)
                | GitEvent::RemotesChanged => {}
            }),
        ];
        Self {
            tab: CommitTab::Commit,
            shelf: cx.new(|cx| super::ShelfPanel::new(git.clone(), workspace.clone(), cx)),
            stash: cx.new(|cx| super::StashPanel::new(git.clone(), workspace.clone(), cx)),
            git,
            workspace,
            message,
            completion: None,
            committed_diffs: Vec::new(),
            amend: false,
            amended: None,
            sign_off,
            sign_off_setting: sign_off,
            settings: backend.effective().vcs,
            hooks: true,
            options_open: false,
            history_open: false,
            author,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            by_dir: true,
            collapsed: HashSet::new(),
            checked: HashSet::new(),
            seen: HashSet::new(),
            rows: Vec::new(),
            built: None,
            selected: Vec::new(),
            menu: None,
            view_menu: None,
            preview: false,
            agent_button,
            generating: None,
            generations: 0,
            _subscriptions: subscriptions,
        }
    }

    pub fn tab(&self) -> CommitTab {
        self.tab
    }

    pub fn shelf(&self) -> &Entity<super::ShelfPanel> {
        &self.shelf
    }

    pub fn stash(&self) -> &Entity<super::StashPanel> {
        &self.stash
    }

    pub fn set_tab(&mut self, tab: CommitTab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (shelves, stashes) = (self.git.read(cx).shelves.len(), self.git.read(cx).stashes.len());
        let tab = |id: &'static str, label: String, which: CommitTab, cx: &mut Context<Self>| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .h(px(24.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(metrics::TAB_RADIUS)
                .cursor_pointer()
                .when(self.tab == which, |d| d.bg(p.selected))
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(move |this, _, _, cx| this.set_tab(which, cx)))
                .child(label)
        };
        div()
            .flex_none()
            .h(px(30.))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .child(tab(
                "commit-tab-commit",
                crate::locale::text_in_context("tab", "Commit").to_string(),
                CommitTab::Commit,
                cx,
            ))
            .child(tab(
                "commit-tab-shelf",
                if shelves > 0 {
                    crate::locale::message("Shelf {count}", "count", &shelves.to_string())
                } else {
                    crate::locale::text("Shelf").to_string()
                },
                CommitTab::Shelf,
                cx,
            ))
            .child(tab(
                "commit-tab-stash",
                if stashes > 0 {
                    crate::locale::message("Stash {count}", "count", &stashes.to_string())
                } else {
                    crate::locale::text("Stash").to_string()
                },
                CommitTab::Stash,
                cx,
            ))
    }

    pub fn git(&self) -> &Entity<Git> {
        &self.git
    }

    /// Whether the list of completions is open at the cursor of the message.
    pub fn completing(&self) -> bool {
        self.completion.is_some()
    }

    pub fn message(&self) -> &Entity<TextareaState> {
        &self.message
    }

    pub fn set_amend(&mut self, amend: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.amend = amend;
        if amend {
            let from = self.commit_repositories(cx);
            let git = self.git.read(cx);
            let last: Vec<_> = from.iter().map(|root| git.last_message(Some(root.clone()), cx)).collect();
            cx.spawn_in(window, async move |this, cx| {
                let mut messages: Vec<String> = Vec::new();
                for task in last {
                    if let Some(text) = task.await.filter(|t| !t.trim().is_empty() && !messages.contains(t)) {
                        messages.push(text);
                    }
                }
                let text = messages.join("\n\n");
                this.update_in(cx, |this, window, cx| {
                    let before = this.message.read(cx).value().to_string();
                    if this.amend && this.amended.is_none() && !text.is_empty() {
                        this.message.update(cx, |m, cx| m.set_value(text.clone(), window, cx));
                        this.amended = Some(Amended { filled: text, before, from });
                    }
                })
                .ok();
            })
            .detach();
        } else if let Some(Amended { filled, before, .. }) = self.amended.take()
            && self.message.read(cx).value() == filled
        {
            self.message.update(cx, |m, cx| m.set_value(before, window, cx));
        }
        cx.notify();
    }

    /// The ticked files.
    pub fn checked(&self) -> Vec<PathBuf> {
        let mut files: Vec<_> = self.checked.iter().cloned().collect();
        files.sort();
        files
    }

    pub fn set_checked(&mut self, files: &[PathBuf], on: bool, cx: &mut Context<Self>) {
        for f in files {
            if on {
                self.checked.insert(f.clone());
            } else {
                self.checked.remove(f);
            }
        }
        cx.notify();
    }

    /// The visible rows as `(key, depth, ticked)`.
    pub fn visible(&self) -> Vec<(String, usize, bool)> {
        self.rows.iter().map(|r| (r.key.clone(), r.depth, self.ticked(r))).collect()
    }

    fn rollback_files(&self, cx: &App) -> Vec<PathBuf> {
        let rows = self
            .rows
            .iter()
            .filter(|r| r.staging != Staging::Staged && (self.selected.is_empty() || self.selected.contains(&r.key)));
        let mut files: Vec<PathBuf> = rows.flat_map(|r| r.files.iter().cloned()).collect();
        files.sort();
        files.dedup();
        let git = self.git.read(cx);
        files.retain(|f| git.changes.iter().any(|c| c.path.0 == *f && c.unstaged.is_some()));
        files
    }

    pub fn set_all_folded(&mut self, closed: bool, cx: &mut Context<Self>) {
        self.collapsed = if closed {
            self.rows.iter().filter(|r| !matches!(r.item, Item::File { .. })).map(|r| r.key.clone()).collect()
        } else {
            HashSet::new()
        };
        cx.notify();
    }

    pub fn set_by_dir(&mut self, on: bool, cx: &mut Context<Self>) {
        self.by_dir = on;
        cx.notify();
    }

    pub fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_then(false, window, cx);
    }

    pub fn commit_and_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_then(true, window, cx);
    }

    /// The repositories a commit goes to now: those of the ticked (or staged) files, else the primary one.
    fn commit_repositories(&self, cx: &App) -> Vec<PathBuf> {
        let git = self.git.read(cx);
        let roots = git.root_paths();
        let files = match () {
            () if git.merging() => Vec::new(),
            () if self.settings.git.staging_area => git.staged().into_iter().map(|c| c.path.0.clone()).collect(),
            () => self.checked(),
        };
        let owners = super::submodules::by_repository(&roots, &files);
        if owners.is_empty() {
            return roots.into_iter().take(1).collect();
        }
        roots.into_iter().filter(|r| owners.iter().any(|(owner, _)| owner == r)).collect()
    }

    fn commit_then(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.message.read(cx).value().to_string();
        let targets = self.commit_repositories(cx);
        let other = self.amended.as_ref().filter(|a| self.amend && !message.trim().is_empty() && a.from != targets);
        let Some(from) = other.map(|a| a.from.clone()) else { return self.commit_now(push, window, cx) };
        // The message is another repository's: amending would replace the last message of the targets with it.
        let git = self.git.read(cx);
        let (sources, names) = (git.repository_names(&from), git.repository_names(&targets));
        let panel = cx.entity();
        let warning = "This commit message was loaded from {sources}. Amending with it replaces the last commit message in {targets}.";
        let instead = "To load the message of {targets} instead, cancel, then clear and select Amend again.";
        let prompt = crate::prompt::Prompt {
            title: crate::locale::text("Commit Message from Another Repository").to_string(),
            body: format!(
                "{}\n\n{}",
                crate::locale::messages(warning, &[("sources", &sources), ("targets", &names)]),
                crate::locale::message(instead, "targets", &names)
            ),
            input: None,
            choices: vec![
                crate::prompt::Choice::new("Amend Anyway", move |_, window, cx| {
                    panel.update(cx, |p, cx| {
                        // A refresh meanwhile may have ended Amend or changed what it goes to.
                        let same =
                            p.amend && p.message.read(cx).value() == message && p.commit_repositories(cx) == targets;
                        if same {
                            return p.commit_now(push, window, cx);
                        }
                        let text = crate::locale::text("The repository for the amend target has changed.").to_string();
                        p.workspace.update(cx, |w, cx| w.notify(crate::prompt::Level::Warning, text, cx)).ok();
                    })
                }),
                crate::prompt::Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn commit_now(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let request = self.request(push, cx);
        self.git.update(cx, |g, cx| g.commit_checked(request, window, cx));
    }

    /// What Commit would commit now.
    pub(crate) fn request(&self, push: bool, cx: &App) -> CommitRequest {
        CommitRequest {
            message: self.message.read(cx).value().to_string(),
            amend: self.amend,
            sign_off: self.sign_off,
            author: Some(self.author.read(cx).value().to_string()),
            no_hooks: !self.hooks,
            include: (!self.settings.git.staging_area && !self.git.read(cx).merging()).then(|| self.checked()),
            push,
        }
    }

    /// Generate Commit Message with Agent: the agent new tasks start with (or the one of the latest task) reads
    /// what Commit would commit and its reply fills the message box. Editors are saved first, as Commit does.
    pub fn generate_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generating.is_some() {
            return;
        }
        let panel = cx.entity().downgrade();
        let window_handle = window.window_handle();
        self.git.update(cx, |g, cx| {
            g.after_saving(
                // Without unsaved editors this runs at once, inside this update: start once it is over.
                move |_, cx| {
                    cx.defer(move |cx| {
                        window_handle
                            .update(cx, |_, window, cx| {
                                panel.update(cx, |p, cx| p.start_generation(window, cx)).ok();
                            })
                            .ok();
                    })
                },
                cx,
            )
        });
    }

    fn start_generation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generating.is_some() {
            return;
        }
        let git = self.git.read(cx);
        let request = super::commitmsg::Request {
            roots: git.root_paths(),
            include: (!self.settings.git.staging_area && !git.merging()).then(|| self.checked()),
            draft_agent: self.workspace.upgrade().and_then(|w| w.read(cx).agent_panel().read(cx).provider.clone()),
        };
        let backend = git.backend().clone();
        let before = self.message.read(cx).value().to_string();
        let cancel = ide_core::CancellationToken::new();
        self.generations += 1;
        let id = self.generations;
        self.generating = Some(Generating { id, cancel: cancel.clone() });
        let task = backend.call_trusted(cx, move |host, w| super::commitmsg::generate(host, w, request, cancel));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generating.as_ref().is_none_or(|g| g.id != id) {
                    return;
                }
                this.generating = None;
                let (level, text) = match result {
                    Ok(message) if this.message.read(cx).value() == before => {
                        this.message.update(cx, |m, cx| m.set_value(message, window, cx));
                        cx.notify();
                        return;
                    }
                    Ok(_) => (
                        crate::prompt::Level::Info,
                        crate::locale::text("Commit message not replaced: the message was edited meanwhile")
                            .to_string(),
                    ),
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => return cx.notify(),
                    Err(e) => (
                        crate::prompt::Level::Error,
                        crate::locale::message("Couldn't generate the commit message: {error}", "error", &e.message),
                    ),
                };
                if let Some(ws) = this.workspace.upgrade() {
                    ws.update(cx, |w, cx| w.notify(level, text, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Stops Generate Commit Message with Agent; its task is cancelled and deleted in the background.
    pub fn cancel_generation(&mut self, cx: &mut Context<Self>) {
        if let Some(g) = self.generating.take() {
            g.cancel.cancel();
            cx.notify();
        }
    }

    pub fn generating_message(&self) -> bool {
        self.generating.is_some()
    }

    pub fn message_author(&self) -> &Entity<InputState> {
        &self.author
    }

    pub fn runs_hooks(&self) -> bool {
        self.hooks
    }

    pub fn sign_off(&self) -> bool {
        self.sign_off
    }

    /// A committed file with no changes left has nothing to show: its diff tab goes, others stay.
    fn close_committed_diffs(&mut self, cx: &mut Context<Self>) {
        if self.committed_diffs.is_empty() {
            return;
        }
        let changes = &self.git.read(cx).changes;
        let (kept, gone): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.committed_diffs).into_iter().partition(|p| changes.iter().any(|c| c.path.0 == *p));
        self.committed_diffs = kept;
        if gone.is_empty() {
            return;
        }
        let workspace = self.workspace.clone();
        cx.defer(move |cx| {
            workspace
                .update(cx, |w, cx| {
                    w.editors().update(cx, |a, cx| gone.iter().for_each(|p| a.close_local_diffs(p, cx)))
                })
                .ok();
        });
    }

    /// Reformat Commit Message: wraps the body at the limit of the settings, as one undoable edit.
    pub fn reformat_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let c = &self.settings.commit;
        let (on, limit) = (c.limit_body, c.body_limit as usize);
        let text = self.message.read(cx).value().to_string();
        let wrapped = message::reformat(&text, limit);
        if !on || wrapped == text {
            return;
        }
        self.message.update(cx, |m, cx| {
            let mut caret = m.cursor().min(wrapped.len());
            while !wrapped.is_char_boundary(caret) {
                caret -= 1;
            }
            m.replace_text_in_ranges(&[(0..text.len(), wrapped)], window, cx);
            m.set_selected_range(caret..caret, cx);
        });
        cx.notify();
    }

    /// Opens, narrows or closes the list at the cursor of the message; `ask` is Ctrl+Space.
    fn complete(&mut self, ask: bool, cx: &mut Context<Self>) {
        let state = self.message.read(cx);
        let (text, caret) = (state.value().to_string(), state.cursor());
        let idle = state.selected_range().is_empty() && !state.is_composing();
        let before = self.completion.take();
        cx.notify();
        if !idle {
            return;
        }
        let Some(query) = message::query(&text, caret.min(text.len())) else { return };
        let asked = ask || before.is_some_and(|b| b.asked && b.query.range.start == query.range.start);
        if query.kind == message::Kind::Author {
            self.git.update(cx, |g, cx| g.want_users(cx));
        }
        let git = self.git.read(cx);
        let names: Vec<String> = match query.kind {
            message::Kind::Author => git.users.clone(),
            message::Kind::File => git
                .changes
                .iter()
                .filter(|c| {
                    if self.settings.git.staging_area { c.staged.is_some() } else { self.checked.contains(&c.path.0) }
                })
                .map(|c| c.rel_path.clone())
                .collect(),
        };
        let items = message::matches(&query, &names, asked);
        if !items.is_empty() {
            let active = (asked || query.kind == message::Kind::Author).then_some(0);
            self.completion = Some(Completion { query, items, active, asked });
        }
    }

    /// The names offered at the cursor of the message and the one Enter takes.
    pub fn completions(&self) -> (Vec<String>, Option<usize>) {
        self.completion.as_ref().map(|c| (c.items.clone(), c.active)).unwrap_or_default()
    }

    fn accept_completion(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.completion.take() else { return };
        if let Some(name) = c.items.get(i) {
            let text = message::accepted(&c.query, name);
            let end = c.query.range.start + text.len();
            self.message.update(cx, |m, cx| {
                m.replace_text_in_ranges(&[(c.query.range, text)], window, cx);
                m.set_selected_range(end..end, cx);
                m.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn step_completion(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(c) = &mut self.completion else { return cx.propagate() };
        let n = c.items.len();
        c.active = Some(match (c.active, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn take_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.completion.as_ref().and_then(|c| c.active) {
            Some(i) => {
                cx.stop_propagation();
                self.accept_completion(i, window, cx);
            }
            None => cx.propagate(),
        }
    }

    /// The message field with the list that completes at its cursor.
    fn message_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::base::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};
        div()
            .key_context("CommitMessage")
            .on_action(cx.listener(|this, _: &CompleteMessage, _, cx| this.complete(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_completion(false, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step_completion(true, cx)))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| this.take_completion(window, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| this.take_completion(window, cx)))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.completion.take().is_some() {
                    cx.stop_propagation();
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .child(Textarea::new(&self.message).h(px(64.)))
            .children(self.completion_list(cx))
    }

    fn completion_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.completion.as_ref()?;
        let p = *theme::palette(cx);
        let start = c.query.range.start;
        let at = self.message.read(cx).range_to_bounds(&(start..start))?.bottom_left();
        let first = c.active.map_or(0, |i| i.saturating_sub(COMPLETIONS - 1));
        let rows = c.items.iter().enumerate().skip(first).take(COMPLETIONS).map(|(i, name)| {
            div()
                .id(("commit-complete", i))
                .debug_selector(move || format!("commit-complete-{i}"))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(c.active == Some(i), |d| d.bg(p.selected))
                .hover(|d| d.bg(p.hover))
                .child(div().truncate().child(name.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.accept_completion(i, window, cx);
                    }),
                )
                .into_any_element()
        });
        let list = ctxpop::frame(rows.collect(), cx).max_w(px(420.));
        Some(
            deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(list))
                .with_priority(2)
                .into_any_element(),
        )
    }

    /// The commit-message inspections the message fails.
    pub fn message_problems(&self, cx: &App) -> Vec<String> {
        message_problems(&self.message.read(cx).value(), &self.settings.commit)
    }

    pub fn set_options(&mut self, open: bool, sign_off: bool, hooks: bool, cx: &mut Context<Self>) {
        (self.options_open, self.sign_off, self.hooks) = (open, sign_off, hooks);
        cx.notify();
    }

    pub fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.history_open = !self.history_open && !self.git.read(cx).history.is_empty();
        cx.notify();
    }

    pub fn history_open(&self) -> bool {
        self.history_open
    }

    /// Cmd-K: the window with the cursor in the message.
    pub fn focus_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |m, cx| m.focus(window, cx));
    }

    /// A file that is not unversioned or in conflict starts ticked when it first shows up; ticks of files that left the list go.
    fn sync_checks(&mut self, cx: &App) {
        let git = self.git.read(cx);
        let stamp = (git.revision, git.lists_edits, self.by_dir, self.collapsed.len(), git.changes.len());
        if self.built == Some(stamp) {
            return;
        }
        self.built = Some(stamp);
        let present: HashSet<&PathBuf> = git.changes.iter().map(|c| &c.path.0).collect();
        self.checked.retain(|p| present.contains(p));
        self.seen.retain(|p| present.contains(p));
        let opt_in = |c: &FileStatus| matches!(c.unstaged, Some(ChangeKind::Untracked | ChangeKind::Conflicted));
        for c in git.changes.iter().filter(|c| !opt_in(c)) {
            if self.seen.insert(c.path.0.clone()) {
                self.checked.insert(c.path.0.clone());
            }
        }
        self.seen.extend(git.changes.iter().map(|c| c.path.0.clone()));
        self.rows = if self.settings.git.staging_area {
            staging_rows(&git.changes, self.by_dir, &self.collapsed)
        } else {
            build(&git.changes, &git.lists, self.by_dir, &self.collapsed)
        };
        self.selected.retain(|k| self.rows.iter().any(|r| &r.key == k));
    }

    fn ticked(&self, row: &TreeRow) -> bool {
        match row.staging {
            Staging::Staged => !row.files.is_empty(),
            Staging::Unstaged => false,
            Staging::All => !row.files.is_empty() && row.files.iter().all(|f| self.checked.contains(f)),
        }
    }

    fn toggle_row(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter().find(|r| r.key == key) else { return };
        let (files, on) = (row.files.clone(), !self.ticked(row));
        if row.staging == Staging::All {
            self.set_checked(&files, on, cx);
        } else {
            self.change_stage(files, row.staging, cx);
        }
    }

    fn change_stage(&self, files: Vec<PathBuf>, from: Staging, cx: &mut Context<Self>) {
        if files.is_empty() {
            return;
        }
        if let Some(busy) = self.git.read(cx).busy.clone() {
            if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
                let text =
                    crate::locale::message("{busy} Try again when it finishes.", "busy", &crate::locale::text(&busy));
                overlay.update(cx, |o, cx| o.notify(crate::prompt::Level::Warning, text, cx));
            }
            return;
        }
        self.git.update(cx, |g, cx| match from {
            Staging::Staged => g.unstage(files, cx),
            Staging::Unstaged => g.stage(files, cx),
            Staging::All => {}
        });
    }

    /// Selects a row; with `add` it joins the selection.
    pub fn select(&mut self, key: &str, add: bool, cx: &mut Context<Self>) {
        if add {
            match self.selected.iter().position(|k| k == key) {
                Some(i) => drop(self.selected.remove(i)),
                None => self.selected.push(key.to_owned()),
            }
        } else {
            self.selected = vec![key.to_owned()];
            if self.preview
                && let Some(TreeRow { item: Item::File { path, .. }, .. }) = self.rows.iter().find(|r| r.key == key)
            {
                self.open_diff(path.clone(), cx);
            }
        }
        cx.notify();
    }

    /// Preview Diff: a single click on a file shows its diff beside the changes.
    pub fn set_preview(&mut self, on: bool, cx: &mut Context<Self>) {
        self.preview = on;
        cx.notify();
    }

    pub fn preview(&self) -> bool {
        self.preview
    }

    pub fn by_dir(&self) -> bool {
        self.by_dir
    }

    pub fn view_menu_open(&self) -> bool {
        self.view_menu.is_some()
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    fn fold(&mut self, key: &str, closed: bool, cx: &mut Context<Self>) {
        if closed {
            self.collapsed.insert(key.to_owned());
        } else {
            self.collapsed.remove(key);
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let at = self.selected.last().and_then(|k| self.rows.iter().position(|r| &r.key == k));
        let next = match at {
            Some(i) => (i as isize + delta).clamp(0, self.rows.len() as isize - 1) as usize,
            None => 0,
        };
        if let Some(row) = self.rows.get(next) {
            let key = row.key.clone();
            self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
            self.select(&key, false, cx);
        }
    }

    /// Enter: the diff of a file, or fold a group.
    pub fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected.last().and_then(|k| self.rows.iter().find(|r| &r.key == k)).cloned() else {
            return;
        };
        match &row.item {
            Item::File { path, .. } => self.open_diff(path.clone(), cx),
            _ => self.fold(&row.key, !row.collapsed, cx),
        }
        window.focus(&self.focus, cx);
    }

    /// Opens the diff of `path` as an editor tab.
    pub fn open_diff(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let staging = self
            .selected
            .iter()
            .rev()
            .filter_map(|key| self.rows.iter().find(|r| &r.key == key && r.files.contains(&path)))
            .map(|r| r.staging)
            .next()
            .unwrap_or(Staging::All);
        self.workspace
            .update(cx, |w, cx| {
                w.open_diff(path, cx);
                let Some((tab, _)) = w.editors().read(cx).diff_tab() else { return };
                tab.update(cx, |t, cx| {
                    t.set_from_commit(cx);
                    if staging != Staging::All {
                        t.set_staging(staging, cx);
                    }
                });
            })
            .ok();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        match key {
            "up" => self.step(-1, cx),
            "down" => self.step(1, cx),
            "enter" => self.open_selected(window, cx),
            "space" => {
                let keys = self.selected.clone();
                if self.settings.git.staging_area {
                    let selected = self.rows.iter().filter(|r| keys.contains(&r.key));
                    if let Some(first) = selected.clone().next()
                        && selected.clone().all(|r| r.staging == first.staging)
                    {
                        let mut files: Vec<_> = selected.flat_map(|r| r.files.iter().cloned()).collect();
                        files.sort();
                        files.dedup();
                        self.change_stage(files, first.staging, cx);
                    }
                } else {
                    keys.iter().for_each(|k| self.toggle_row(k, cx));
                }
            }
            "left" | "right" => {
                if let Some(row) = self.selected.last().and_then(|k| self.rows.iter().find(|r| &r.key == k)).cloned()
                    && !matches!(row.item, Item::File { .. })
                {
                    self.fold(&row.key, key == "left", cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub fn open_menu(&mut self, key: &str, at: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.selected.iter().any(|k| k == key) {
            self.selected = vec![key.to_owned()];
        }
        let Some(staging) = self.rows.iter().find(|r| r.key == key).map(|r| r.staging) else { return };
        let rows: Vec<&TreeRow> =
            self.rows.iter().filter(|r| r.staging == staging && self.selected.contains(&r.key)).collect();
        let mut files: Vec<PathBuf> = rows.iter().flat_map(|r| r.files.iter().cloned()).collect();
        files.sort();
        files.dedup();
        let list = match rows.as_slice() {
            [TreeRow { item: Item::List { id, .. }, .. }] if staging == Staging::All && id != UNVERSIONED => {
                Some(id.clone())
            }
            _ => None,
        };
        self.menu = Some(Menu { staging, at, list, files });
        cx.notify();
    }

    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    fn menu_rows(&self, menu: &Menu, cx: &App) -> Vec<MenuRow> {
        let git = self.git.read(cx);
        let status: Vec<&FileStatus> = git.changes.iter().filter(|c| menu.files.contains(&c.path.0)).collect();
        let (can_stage, can_unstage, can_roll) = (
            menu.staging != Staging::Staged && status.iter().any(|c| c.unstaged.is_some()),
            menu.staging != Staging::Unstaged && status.iter().any(|c| c.staged.is_some()),
            menu.staging != Staging::Staged && status.iter().any(|c| c.unstaged.is_some()),
        );
        let common = |rows: &mut Vec<MenuRow>| {
            rows.push(MenuRow::Sep);
            rows.push(MenuRow::item(cmd::STAGE, "Stage").when(can_stage));
            rows.push(MenuRow::item(cmd::UNSTAGE, "Unstage").when(can_unstage));
            rows.push(MenuRow::item(cmd::ROLLBACK, "Rollback\u{2026}").when(can_roll));
        };
        if menu.list.is_some() {
            let active = menu.list.as_deref() == Some(git.lists.active.as_str());
            let mut rows = vec![
                MenuRow::item(cmd::NEW_LIST, "New Changelist\u{2026}"),
                MenuRow::item(cmd::RENAME, "Edit Changelist\u{2026}"),
                MenuRow::item(cmd::SET_ACTIVE, "Set Active Changelist").when(!active),
                MenuRow::item(cmd::DELETE_LIST, "Delete Changelist").when(!active),
            ];
            common(&mut rows);
            return rows;
        }
        let mut rows = vec![
            MenuRow::item(cmd::SHOW_DIFF, "Show Diff").when(menu.files.len() == 1),
            MenuRow::item(cmd::JUMP, "Jump to Source").when(menu.files.len() == 1),
            MenuRow::item(cmd::ASSOCIATED_APP, "Open in Associated Application")
                .when(!self.selected_files(menu.staging).is_empty()),
        ];
        common(&mut rows);
        rows.push(MenuRow::item(cmd::CREATE_PATCH, "Create Patch\u{2026}").when(!status.is_empty()));
        let on_disk = !menu.files.is_empty() && menu.files.iter().all(|f| git.backend.exists(f));
        rows.push(MenuRow::item(cmd::DELETE, "Delete\u{2026}").hint("\u{232B}").when(on_disk));
        rows.push(MenuRow::Sep);
        rows.push(MenuRow::item(cmd::COPY_PATH, "Copy Path"));
        rows.push(MenuRow::item(cmd::COPY_NAME, "Copy File Name"));
        let plugins = self.plugin_entries(menu, cx);
        if !plugins.is_empty() {
            rows.push(MenuRow::Sep);
            rows.extend(crate::plugins::ui::rows(&plugins, cmd::PLUGIN));
        }
        if menu.staging != Staging::All {
            return rows;
        }
        rows.push(MenuRow::Sep);
        let mut moves: Vec<MenuRow> =
            git.lists.lists.iter().enumerate().map(|(i, l)| MenuRow::data(cmd::MOVE + i, l.name.clone())).collect();
        moves.push(MenuRow::item(cmd::NEW_LIST, "New Changelist\u{2026}"));
        rows.push(MenuRow::Sub { label: "Move to Another Changelist".into(), rows: moves });
        rows
    }

    /// The files of `menu` that were not deleted.
    fn remaining(&self, menu: &Menu, cx: &App) -> Vec<PathBuf> {
        let changes = self.git.read(cx).changes.iter().filter(|c| menu.files.contains(&c.path.0));
        changes.filter(|c| c.unstaged.or(c.staged) != Some(ChangeKind::Deleted)).map(|c| c.path.0.clone()).collect()
    }

    fn plugin_entries(&self, menu: &Menu, cx: &App) -> Vec<crate::plugins::ui::MenuEntry> {
        use crate::plugins::ui;
        ui::changes_menu(ui::CHANGES, &self.remaining(menu, cx), &self.git.read(cx).backend, cx)
    }

    /// The files of the selected file rows that are on disk.
    fn selected_files(&self, staging: Staging) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self
            .rows
            .iter()
            .filter(|r| r.staging == staging && self.selected.contains(&r.key))
            .filter_map(|r| if let Item::File { path, .. } = &r.item { Some(path.clone()) } else { None })
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        files.dedup();
        files
    }

    pub fn run_command(&mut self, command: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        cx.notify();
        let git = self.git.clone();
        let status: Vec<FileStatus> =
            git.read(cx).changes.iter().filter(|c| menu.files.contains(&c.path.0)).cloned().collect();
        let paths = |keep: &dyn Fn(&FileStatus) -> bool| -> Vec<PathBuf> {
            status.iter().filter(|c| keep(c)).map(|c| c.path.0.clone()).collect()
        };
        let rels: Vec<String> = status.iter().map(|c| c.rel_path.clone()).collect();
        match command {
            cmd::SHOW_DIFF => menu.files.first().cloned().into_iter().for_each(|p| self.open_diff(p, cx)),
            cmd::JUMP => {
                if let Some(path) = menu.files.first().cloned() {
                    self.workspace.update(cx, |w, cx| w.open_file(path, None, window, cx)).ok();
                }
            }
            cmd::ASSOCIATED_APP => {
                for path in self.selected_files(menu.staging) {
                    if let Err(e) = crate::tree::open_with_system(&path, cx) {
                        let text = crate::locale::messages(
                            "Cannot open {file} with its application: {error}",
                            &[("file", &path.display().to_string()), ("error", &e.to_string())],
                        );
                        self.workspace.update(cx, |w, cx| w.notify(crate::prompt::Level::Error, text, cx)).ok();
                        break;
                    }
                }
            }
            cmd::STAGE => {
                let files = paths(&|c| c.unstaged.is_some());
                self.set_checked(&files, true, cx);
                git.update(cx, |g, cx| g.stage(files, cx));
            }
            cmd::UNSTAGE => {
                let files = paths(&|c| c.staged.is_some());
                self.set_checked(&files, false, cx);
                git.update(cx, |g, cx| g.unstage(files, cx));
            }
            cmd::ROLLBACK => {
                let files = paths(&|c| c.unstaged.is_some());
                git.update(cx, |g, cx| g.confirm_rollback(files, window, cx));
            }
            cmd::DELETE => git.update(cx, |g, cx| g.confirm_delete(menu.files.clone(), window, cx)),
            cmd::CREATE_PATCH => git.update(cx, |g, cx| g.ask_changes_patch(paths(&|_| true), window, cx)),
            cmd::COPY_PATH | cmd::COPY_NAME => {
                let text: Vec<String> = menu
                    .files
                    .iter()
                    .map(|p| {
                        if command == cmd::COPY_PATH {
                            p.display().to_string()
                        } else {
                            p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                        }
                    })
                    .collect();
                cx.write_to_clipboard(ClipboardItem::new_string(text.join("\n")));
            }
            cmd::NEW_LIST => self.ask_list("New Changelist", String::new(), None, rels, window, cx),
            cmd::RENAME => {
                let id = menu.list.clone().unwrap_or_default();
                let name =
                    git.read(cx).lists.lists.iter().find(|l| l.id == id).map(|l| l.name.clone()).unwrap_or_default();
                self.ask_list("Edit Changelist", name, Some(id), Vec::new(), window, cx);
            }
            cmd::SET_ACTIVE => {
                let id = menu.list.clone().unwrap_or_default();
                git.update(cx, |g, cx| g.edit_lists(|s| s.active = id, cx));
            }
            cmd::DELETE_LIST => {
                let id = menu.list.clone().unwrap_or_default();
                git.update(cx, |g, cx| {
                    g.edit_lists(
                        |s| {
                            super::remove_list(s, &id);
                        },
                        cx,
                    )
                });
            }
            n if n >= cmd::PLUGIN => {
                if let Some(entry) = self.plugin_entries(&menu, cx).get(n - cmd::PLUGIN) {
                    window.dispatch_action(Box::new(entry.action(None, &self.remaining(&menu, cx))), cx);
                }
            }
            n if n >= cmd::MOVE => {
                let id = git.read(cx).lists.lists.get(n - cmd::MOVE).map(|l| l.id.clone());
                if let Some(id) = id {
                    git.update(cx, |g, cx| g.edit_lists(|s| super::move_files(s, &rels, &id), cx));
                }
            }
            _ => {}
        }
    }

    /// Asks for a list name; `rename` edits that list, else a new one is made and `rels` move into it.
    fn ask_list(
        &mut self,
        title: &str,
        name: String,
        rename: Option<String>,
        rels: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git.clone();
        let prompt = crate::prompt::Prompt {
            title: title.to_owned(),
            body: String::new(),
            input: Some(name),
            choices: vec![
                crate::prompt::Choice::new("OK", move |text, _, cx| {
                    let name = text.unwrap_or_default().trim().to_owned();
                    if name.is_empty() {
                        return;
                    }
                    git.update(cx, |g, cx| {
                        g.edit_lists(
                            |s| match rename {
                                Some(id) => {
                                    s.lists.iter_mut().filter(|l| l.id == id).for_each(|l| l.name = name.clone())
                                }
                                None => {
                                    let id = super::add_list(s, &name);
                                    super::move_files(s, &rels, &id);
                                }
                            },
                            cx,
                        )
                    });
                })
                .primary(),
                crate::prompt::Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    /// Whether the panel is too narrow for the name and the folder of a file row.
    fn cut_off(&self, row: &TreeRow, label: &str, hint: &str, window: &Window) -> bool {
        let width = |text: &str, size: Pixels| {
            let run = window.text_style().to_run(text.len());
            window.text_system().shape_line(text.to_owned().into(), size, &[run], None).width
        };
        let list = self.scroll.0.borrow().base_handle.bounds().size.width;
        // The paddings, the icon, the checkbox and the gaps between them.
        let rest = px(6. + 16. * row.depth as f32 + 8. + 3. * 4.) + metrics::ICON * 2.;
        list > px(0.) && width(label, metrics::fs_ui()) + width(hint, metrics::fs_small()) + rest > list
    }

    /// The path a hover over the file row `rel` shows: only of a row the panel cuts off.
    pub fn row_tooltip(&self, rel: &str, window: &Window) -> Option<String> {
        self.rows.iter().find_map(|r| match &r.item {
            Item::File { path, rel: own } if own == rel => {
                let name = path.file_name()?.to_string_lossy().into_owned();
                let dir = Path::new(rel).parent().filter(|_| !self.by_dir).map(|d| d.display().to_string());
                self.cut_off(r, &name, &dir.unwrap_or_default(), window).then(|| own.clone())
            }
            _ => None,
        })
    }

    fn row_view(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let row = &self.rows[i];
        let key = row.key.clone();
        let (ticked, selected) = (self.ticked(row), self.selected.contains(&row.key));
        let git = self.git.read(cx);
        let status = |path: &PathBuf| git.changes.iter().find(|c| c.path.0 == *path);
        let (label, hint, tone, sel) = match &row.item {
            Item::List { id, name, active } => {
                let shown = if id == UNVERSIONED || id == "staged" || id == "unstaged" {
                    crate::locale::text(name).to_string()
                } else {
                    name.clone()
                };
                let text = if *active { crate::locale::message("{name} (active)", "name", &shown) } else { shown };
                (text, file_count(row.files.len()), p.fg_strong, format!("commit-group-{name}"))
            }
            Item::Dir { name } => (name.clone(), file_count(row.files.len()), p.fg, format!("commit-dir-{name}")),
            Item::File { path, rel } => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let name = match status(path).and_then(|c| c.renamed_from.as_deref()) {
                    Some(from) => format!("{} -> {name}", from.rsplit('/').next().unwrap_or(from)),
                    None => name,
                };
                let dir = Path::new(rel).parent().filter(|d| !self.by_dir && !d.as_os_str().is_empty());
                let kind = status(path).and_then(|c| match row.staging {
                    Staging::Staged => c.staged,
                    Staging::Unstaged => c.unstaged,
                    Staging::All => c.unstaged.or(c.staged),
                });
                let tone = match kind {
                    Some(ChangeKind::Added) => p.vcs_added,
                    Some(ChangeKind::Deleted) => p.vcs_deleted,
                    Some(ChangeKind::Untracked) => p.vcs_untracked,
                    Some(ChangeKind::Conflicted) => p.vcs_conflict,
                    _ => p.vcs_modified,
                };
                let mut hint = dir.map(|d| d.display().to_string()).unwrap_or_default();
                if git.is_submodule(path) {
                    hint = if hint.is_empty() {
                        crate::locale::text("submodule").to_string()
                    } else {
                        crate::locale::message("{hint} \u{b7} submodule", "hint", &hint)
                    };
                } else if let Some(repo) = git.repository_of(path) {
                    hint = if hint.is_empty() { repo } else { format!("{repo}/{hint}") };
                }
                (name, hint, tone, format!("commit-file-{rel}"))
            }
        };
        let is_file = matches!(row.item, Item::File { .. });
        let sel = match row.staging {
            Staging::Staged if row.depth > 0 => format!("{sel}-staged"),
            Staging::Unstaged if row.depth > 0 => format!("{sel}-unstaged"),
            _ => sel,
        };
        let icon = match &row.item {
            Item::File { path, .. } => {
                crate::icons::file_icon(&path.file_name().unwrap_or_default().to_string_lossy(), metrics::ICON, cx)
            }
            _ => crate::icons::icon(if row.collapsed { "chevron-right" } else { "chevron-down" }, metrics::ICON, cx),
        };
        let (click_key, menu_key, check_key) = (key.clone(), key.clone(), key.clone());
        let action = if row.staging == Staging::All {
            let check_id = SharedString::from(format!("{sel}-check"));
            let check_sel = format!("{sel}-check");
            div()
                .debug_selector(move || check_sel.clone())
                .child(
                    Checkbox::new(check_id)
                        .checked(ticked)
                        .on_click(cx.listener(move |this, _: &bool, _, cx| this.toggle_row(&check_key, cx))),
                )
                .into_any_element()
        } else if row.files.is_empty() {
            div().w(metrics::ICON).into_any_element()
        } else {
            let (icon, label) = if ticked { ("minus", "Unstage") } else { ("plus", "Stage") };
            let id = format!("{sel}-action");
            div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .tooltip(theme::tooltip(label))
                .rounded(metrics::TAB_RADIUS)
                .hover(|d| d.bg(p.toolbar_hover))
                .child(crate::icons::icon(icon, metrics::ICON, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_row(&check_key, cx);
                }))
                .into_any_element()
        };
        let path = if let Item::File { path, .. } = &row.item { Some(path.clone()) } else { None };
        let (collapsed, focused) = (row.collapsed, self.focus.contains_focused(window, cx));
        let whole = match &row.item {
            Item::File { rel, .. } if self.cut_off(row, &label, &hint, window) => Some(rel.clone()),
            _ => None,
        };
        let staging = row.staging;
        let line = div()
            .id(("commit-row", i))
            .debug_selector(move || sel.clone())
            .w_full()
            .rounded(metrics::control_radius())
            .h(px(22.))
            .pl(px(16. * row.depth as f32))
            .pr(px(2.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .cursor_pointer()
            .when(selected, |d| d.bg(if focused { p.selected } else { p.selected_inactive }))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .when_some(whole, |d, rel| d.tooltip(theme::tooltip_raw(rel)))
            .when(staging != Staging::All, |d| {
                d.can_drop(move |any, _, _| {
                    any.downcast_ref::<ChangesDrag>()
                        .and_then(|d| d.staged.as_ref())
                        .is_some_and(|(from, _)| *from != staging)
                })
                .drag_over::<ChangesDrag>(move |d, _, _, _| d.bg(p.hover))
                .on_drop(cx.listener(|this, drag: &ChangesDrag, _, cx| {
                    if let Some((from, files)) = drag.staged.clone() {
                        this.change_stage(files, from, cx)
                    }
                }))
            })
            .child(icon)
            .child(action)
            .child(div().truncate().text_color(if is_file { tone } else { p.fg }).child(label))
            .child(div().flex_1().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(hint))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select(&click_key, event.modifiers().platform, cx);
                if event.click_count() >= 2 {
                    if let Some(path) = path.clone() {
                        this.open_diff(path, cx);
                    }
                } else if !is_file {
                    this.fold(&click_key, !collapsed, cx);
                }
            }))
            .when(!row.files.is_empty(), |d| {
                d.on_drag(self.dragged(row, selected), |drag, _, _, cx| cx.new(|_| drag.clone()))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.open_menu(&menu_key, event.position, cx);
                }),
            );
        div().w_full().px(px(6.)).child(line).into_any_element()
    }

    /// What a drag of `row` carries: every selected file when the row is one of them.
    fn dragged(&self, row: &TreeRow, selected: bool) -> ChangesDrag {
        let files = |half: Option<Staging>| {
            let mut out: Vec<PathBuf> = Vec::new();
            for r in &self.rows {
                let dragged = if selected { self.selected.contains(&r.key) } else { r.key == row.key };
                if dragged && half.is_none_or(|h| r.staging == h) {
                    out.extend(r.files.iter().cloned());
                }
            }
            let mut seen = HashSet::new();
            out.retain(|f| seen.insert(f.clone()));
            out
        };
        let paths = files(None);
        let staged = (row.staging != Staging::All).then(|| (row.staging, files(Some(row.staging))));
        let label = match paths.as_slice() {
            [one] => one.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            many => file_count(many.len()),
        };
        ChangesDrag { paths, staged, label }
    }

    fn view_menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.view_menu?;
        let rows = vec![
            MenuRow::item(0, "Group By Directory").active(self.by_dir),
            MenuRow::Sep,
            MenuRow::item(1, "Show Diff Preview").active(self.preview),
        ];
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "commit-view-menu",
                at,
                &rows,
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |p, cx| {
                            p.view_menu = None;
                            if id == 0 {
                                p.set_by_dir(!p.by_dir, cx);
                            } else {
                                p.set_preview(!p.preview, cx);
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.view_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    fn menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let (at, rows) = (menu.at, self.menu_rows(menu, cx));
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "commit-menu",
                at,
                &rows,
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, window, cx| panel.update(cx, |p, cx| p.run_command(id, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    /// The merge waiting for its commit: what it is and how to give it up.
    fn merge_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let git = self.git.read(cx);
        let conflicts = git.changes.iter().filter(|c| c.unstaged == Some(ChangeKind::Conflicted)).count();
        let text = match git.branch_name() {
            Some(b) => crate::locale::message("Merging into '{branch}'", "branch", b),
            None => crate::locale::text("Merging").to_string(),
        };
        let text = if conflicts > 0 {
            crate::locale::messages(
                "{text} \u{b7} {count} conflicts",
                &[("text", &text), ("count", &conflicts.to_string())],
            )
        } else {
            crate::locale::message("{text} \u{b7} commit to conclude", "text", &text)
        };
        div()
            .id("commit-merge-banner")
            .debug_selector(|| "commit-merge-banner".to_owned())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(28.))
            .border_t_1()
            .border_color(p.border)
            .text_size(metrics::fs_small())
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(div().debug_selector(|| "commit-abort-merge".to_owned()).child(
                Button::new("commit-abort-merge").ghost().small().label(crate::locale::text("Abort Merge")).on_click(
                    cx.listener(|this, _, window, cx| this.git.update(cx, |g, cx| g.abort_merge(window, cx))),
                ),
            ))
    }

    /// The rebase that stopped on a conflict or to edit a commit: Continue, Skip or Abort.
    fn rebase_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let git = self.git.read(cx);
        let conflicts = git.changes.iter().filter(|c| c.unstaged == Some(ChangeKind::Conflicted)).count();
        let text = match git.branch_name() {
            Some(b) => crate::locale::message("Rebasing '{branch}'", "branch", b),
            None => crate::locale::text("Rebasing").to_string(),
        };
        let text = if conflicts > 0 {
            crate::locale::messages(
                "{text} \u{b7} {count} conflicts",
                &[("text", &text), ("count", &conflicts.to_string())],
            )
        } else {
            crate::locale::message("{text} \u{b7} stopped", "text", &text)
        };
        let step = |id: &'static str, label: &'static str, op: fn() -> GitOperation| {
            div().debug_selector(move || id.to_owned()).child(
                Button::new(id).ghost().small().label(crate::locale::text(label)).on_click(cx.listener(
                    move |this, _, window, cx| this.git.update(cx, |g, cx| g.confirm_rebase_step(op(), window, cx)),
                )),
            )
        };
        div()
            .id("commit-rebase-banner")
            .debug_selector(|| "commit-rebase-banner".to_owned())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(28.))
            .border_t_1()
            .border_color(p.border)
            .text_size(metrics::fs_small())
            .child(div().flex_1().min_w_0().truncate().child(text))
            .when(conflicts == 0, |d| d.child(step("commit-rebase-continue", "Continue", || GitOperation::Continue)))
            .child(step("commit-rebase-skip", "Skip Commit", || GitOperation::Skip))
            .child(step("commit-rebase-abort", "Abort Rebase", || GitOperation::Abort {
                expected: None,
                expected_rebase: None,
            }))
    }

    fn commit_box(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.git.read(cx).backend().clone();
        let plugin_buttons = crate::plugins::ui::toolbar("commit.message", &Default::default(), None, &backend, cx);
        let plugin_checks = self.options_open.then(|| crate::plugins::commit::check_boxes(&backend, cx));
        let text = self.message.read(cx).value().to_string();
        let field = self.message_field(cx).into_any_element();
        let git = self.git.read(cx);
        let count = if self.settings.git.staging_area { git.staged().len() } else { self.checked.len() };
        let block = git.commit_block_for(&text, self.amend, count);
        let theme = cx.theme();
        let history: Vec<_> = git
            .history
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let text = m.clone();
                div()
                    .id(("commit-history", i))
                    .debug_selector(move || format!("commit-history-{i}"))
                    .px_1()
                    .truncate()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.muted))
                    .child(m.lines().next().unwrap_or_default().to_owned())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.message.update(cx, |m, cx| m.set_value(text.clone(), window, cx));
                        this.history_open = false;
                        cx.notify();
                    }))
            })
            .collect();
        let button = |id: &'static str, label: &'static str, push: bool| {
            div().debug_selector(move || id.to_owned()).child(
                Button::new(id)
                    .small()
                    .when(!push, |b| b.primary())
                    .label(crate::locale::text(label))
                    .disabled(block.is_some())
                    .on_click(cx.listener(move |this, _, window, cx| this.commit_then(push, window, cx))),
            )
        };
        div()
            .id("git-commit")
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(field)
            .children(message_problems(&text, &self.settings.commit).into_iter().enumerate().map(|(i, problem)| {
                div()
                    .debug_selector(move || format!("commit-message-problem-{i}"))
                    .text_size(metrics::fs_small())
                    .text_color(crate::theme::palette(cx).warning)
                    .child(problem)
            }))
            .when(long_body(&text, &self.settings.commit), |d| {
                d.child(
                    div().flex().child(
                        div().debug_selector(|| "commit-reformat".to_owned()).child(
                            Button::new("commit-reformat")
                                .ghost()
                                .small()
                                .label(crate::locale::text("Reformat"))
                                .tooltip(crate::locale::text("Reformat Commit Message"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reformat_message(window, cx);
                                    this.focus_message(window, cx);
                                })),
                        ),
                    ),
                )
            })
            .children(self.workspace.upgrade().and_then(|w| {
                crate::gitlab::references::reference_row("git-commit-references", &text, w.read(cx).gitlab(), cx)
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().debug_selector(|| "git-amend".to_owned()).child(
                        Checkbox::new("git-amend").label(crate::locale::text("Amend")).checked(self.amend).on_click(
                            cx.listener(|this, checked: &bool, window, cx| this.set_amend(*checked, window, cx)),
                        ),
                    ))
                    .child(div().flex_1())
                    .children(plugin_buttons)
                    .when(self.agent_button && self.generating.is_none(), |d| {
                        d.child(
                            tool(
                                "commit-generate-message",
                                "toolwindow-agents",
                                "Generate Commit Message with Agent",
                                false,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.generate_message(window, cx))),
                        )
                    })
                    .child(
                        div().debug_selector(|| "commit-history-button".to_owned()).child(
                            Button::new("commit-history-toggle")
                                .ghost()
                                .small()
                                .label(crate::locale::text("History"))
                                .disabled(git.history.is_empty())
                                .selected(self.history_open)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_history(cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "commit-options-button".to_owned()).child(
                            Button::new("commit-options-toggle")
                                .ghost()
                                .small()
                                .label(crate::locale::text("Options"))
                                .selected(self.options_open)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.options_open = !this.options_open;
                                    cx.notify();
                                })),
                        ),
                    ),
            )
            .when(self.generating.is_some(), |d| {
                d.child(
                    div()
                        .debug_selector(|| "commit-generating".to_owned())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .child(crate::locale::text("Generating the commit message with the agent\u{2026}")),
                        )
                        .child(
                            div().debug_selector(|| "commit-generate-cancel".to_owned()).child(
                                Button::new("commit-generate-cancel")
                                    .ghost()
                                    .small()
                                    .label(crate::locale::text("Cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_generation(cx))),
                            ),
                        ),
                )
            })
            .when(self.history_open, |d| {
                d.child(div().id("commit-history-list").max_h(px(120.)).overflow_y_scroll().children(history))
            })
            .when(self.options_open, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(Input::new(&self.author))
                        .child(
                            div().debug_selector(|| "commit-sign-off".to_owned()).child(
                                Checkbox::new("commit-sign-off")
                                    .label(crate::locale::text("Sign-off commit"))
                                    .checked(self.sign_off)
                                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                                        this.sign_off = *on;
                                        cx.notify();
                                    })),
                            ),
                        )
                        .child(
                            div().debug_selector(|| "commit-hooks".to_owned()).child(
                                Checkbox::new("commit-hooks")
                                    .label(crate::locale::text("Run Git hooks"))
                                    .checked(self.hooks)
                                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                                        this.hooks = *on;
                                        cx.notify();
                                    })),
                            ),
                        )
                        .children(plugin_checks.into_iter().flatten()),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(button("commit-button", "Commit", false))
                    .child(button("commit-push-button", "Commit and Push", true)),
            )
            .children(
                block.map(|reason| {
                    div().text_sm().text_color(theme.muted_foreground).child(crate::locale::text(reason))
                }),
            )
            .children(git.busy.clone().map(|b| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(div().flex_1().truncate().child(format!("{} {}", crate::locale::text(&b), git.progress)))
                    .when(git.committing(), |d| {
                        d.child(div().debug_selector(|| "commit-cancel".to_owned()).child(
                            Button::new("commit-cancel").ghost().small().label(crate::locale::text("Cancel")).on_click(
                                cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.cancel_commit(cx))),
                            ),
                        ))
                    })
            }))
            .when(!git.output.is_empty(), |d| {
                d.child(
                    div()
                        .id("git-output")
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(git.output.clone()),
                )
            })
    }
}

impl Focusable for CommitPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CommitPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::vim::tick_message(&self.message, window, cx);
        self.git.update(cx, |g, cx| g.sync(cx));
        let (repo, busy) = {
            let g = self.git.read(cx);
            (g.repo, g.busy.is_some())
        };
        let root = div().size_full().flex().flex_col();
        if repo == RepoState::NotRepo {
            let git = self.git.clone();
            return root
                .p_3()
                .gap_2()
                .child(crate::locale::text("This project is not a git repository."))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            Button::new("commit-init")
                                .primary()
                                .small()
                                .label(crate::locale::text("Initialize repository"))
                                .disabled(busy)
                                .on_click(move |_, _, cx| git.update(cx, |g, cx| g.init_repository(cx))),
                        )
                        .child(
                            Button::new("commit-share")
                                .small()
                                .label(crate::locale::text("Share Project on GitHub\u{2026}"))
                                .disabled(busy)
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(crate::menus::GitShareGitHub), cx)
                                }),
                        ),
                )
                .into_any_element();
        }
        if self.tab != CommitTab::Commit {
            let panel = match self.tab {
                CommitTab::Shelf => self.shelf.clone().into_any_element(),
                _ => self.stash.clone().into_any_element(),
            };
            return root.child(self.tabs(cx)).child(div().flex_1().min_h_0().child(panel)).into_any_element();
        }
        self.sync_checks(cx);
        let p = *theme::palette(cx);
        let count = self.rows.len();
        let list = uniform_list(
            "commit-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                range.filter(|i| *i < this.rows.len()).map(|i| this.row_view(i, window, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0();
        let empty = self.git.read(cx).changes.is_empty();
        root.relative()
            .key_context("CommitPanel")
            .on_action(cx.listener(|this, _: &CommitChanges, window, cx| this.commit(window, cx)))
            .on_action(cx.listener(|this, _: &CommitAndPush, window, cx| this.commit_and_push(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleAmend, window, cx| this.set_amend(!this.amend, window, cx)))
            .on_action(cx.listener(|this, _: &ShowHistory, _, cx| this.toggle_history(cx)))
            .on_action(cx.listener(|this, _: &ReformatMessage, window, cx| this.reformat_message(window, cx)))
            .child(self.tabs(cx))
            .child(
                div()
                    .flex_none()
                    .h(px(28.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .child(
                        tool("commit-refresh", "refresh", "Refresh", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.refresh_roots(cx)))),
                    )
                    .child(
                        tool("commit-commit", "commit", "Commit\u{2026}", false, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.focus_message(window, cx))),
                    )
                    .child(tool("commit-rollback", "undo", "Rollback\u{2026}", false, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            let files = this.rollback_files(cx);
                            this.git.update(cx, |g, cx| g.confirm_rollback(files, window, cx));
                        },
                    )))
                    .child(tool("commit-shelve", "shelve", "Shelve Changes\u{2026}", false, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            let files =
                                if this.settings.git.staging_area { this.rollback_files(cx) } else { this.checked() };
                            this.git.update(cx, |g, cx| g.ask_shelve(files, window, cx));
                        },
                    )))
                    .when(!self.settings.git.staging_area, |d| {
                        d.child(tool("commit-new-list", "changelist", "New Changelist", false, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.ask_list("New Changelist", String::new(), None, Vec::new(), window, cx)
                            }),
                        ))
                    })
                    .child(tool("commit-update", "git-pull", "Update Project\u{2026}", false, cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.git.update(cx, |g, cx| g.popup_action("git-act-update", window, cx))
                        }),
                    ))
                    .child(tool("commit-view-options", "eye", "View Options", self.view_menu.is_some(), cx).on_click(
                        cx.listener(|this, e: &ClickEvent, _, cx| {
                            this.view_menu = Some(e.position());
                            cx.notify();
                        }),
                    ))
                    .child(
                        tool("commit-preview", "editor-preview", "Preview Diff", self.preview, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.set_preview(!this.preview, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        tool("commit-expand-all", "expand-all", "Expand All", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.set_all_folded(false, cx))),
                    )
                    .child(
                        tool("commit-collapse-all", "collapse-all", "Collapse All", false, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.set_all_folded(true, cx))),
                    ),
            )
            .child(
                div()
                    .id("commit-tree")
                    .key_context("CommitTree")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.on_key(event, window, cx)))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(list)
                    .when(empty, |d| {
                        d.child(div().p_2().text_color(p.fg_muted).child(crate::locale::text("No changes")))
                    }),
            )
            .children(self.git.read(cx).merging().then(|| self.merge_banner(cx)))
            .children(self.git.read(cx).rebasing().then(|| self.rebase_banner(cx)))
            .child(self.commit_box(cx))
            .children(self.menu_view(cx))
            .children(self.view_menu_view(cx))
            .into_any_element()
    }
}

pub(crate) fn tool(id: &'static str, name: &'static str, tip: &'static str, on: bool, cx: &App) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(id)
        .debug_selector(move || id.into())
        .size(px(22.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(metrics::TAB_RADIUS)
        .cursor_pointer()
        .when(on, |d| d.bg(p.selected))
        .hover(|d| d.bg(p.toolbar_hover))
        .tooltip(theme::tooltip(tip))
        .child(crate::icons::icon(name, metrics::ICON, cx))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_message_inspections_warn_about_a_long_subject_a_missing_blank_line_and_long_body_lines() {
        let settings = ide_core::workflow_settings::CommitSettings {
            subject_limit: 10,
            limit_body: true,
            body_limit: 8,
            ..Default::default()
        };
        assert!(super::message_problems("Short one\n\nbody", &settings).is_empty());
        assert_eq!(
            super::message_problems("A subject that is long\nbody right after it", &settings),
            vec![
                "Subject is 22 characters long; the limit is 10".to_owned(),
                "Leave a blank line between the subject and the body".to_owned(),
                "Line 2 is longer than 8 characters".to_owned(),
            ]
        );
        let off = ide_core::workflow_settings::CommitSettings {
            limit_subject: false,
            blank_line_after_subject: false,
            ..settings
        };
        assert_eq!(super::message_problems("A subject that is long\nbody\nmore than eight", &off).len(), 1);
    }

    #[test]
    fn the_counter_has_a_singular() {
        assert_eq!(super::file_count(1), "1 file");
        assert_eq!(super::file_count(3), "3 files");
    }
}
