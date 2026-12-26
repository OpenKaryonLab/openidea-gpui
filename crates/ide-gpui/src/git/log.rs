//! The Git tool window at the bottom, as the web log: branches tree, commit list with its graph, filter bar,
//! details of the selected commit, and the diff of the shown commit or file.

use super::ChecksSender;
use super::checks;
use super::graph::{self, RefKind};
use super::revtree::RevisionBrowser;
use super::{Git, GitEvent, LogFilter, RepoState, date, day_range, range_label};
use crate::ctxpop::{self, Row};
use crate::difftab::ChainFile;
use crate::icons;
use crate::plugins::ui;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{Branch, ChangeKind, LogOrder};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

mod view;
pub use view::CopyFiles;
pub use view::ViewOptions;

actions!(git_log, [FocusLogFilter]);

fn bind_keys(cx: &mut App) {
    struct Bound;
    impl Global for Bound {}
    if !cx.has_global::<Bound>() {
        cx.set_global(Bound);
        cx.bind_keys([KeyBinding::new("ctrl-l", FocusLogFilter, Some("GitLog"))]);
    }
}

pub const ROW: f32 = 26.;
/// The height of a branch or tag chip.
const CHIP: f32 = 18.;
/// `--log-subject-min` of the web, 10ch.
const SUBJECT_MIN: f32 = 70.;
/// The least the commit column keeps, chips and message: in a narrow window the text columns give way to it.
const COMMIT_MIN: f32 = 140.;
pub const LANE: f32 = 14.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BRow {
    Head,
    Section { key: String, name: &'static str },
    Folder { key: String, name: String, depth: usize },
    Branch { index: usize, name: String, depth: usize },
}

/// The rows of the branches pane: HEAD, then Local and Remote, each grouped into folders by the `/` in the names
/// when `group` is on.
pub fn branch_rows(branches: &[Branch], collapsed: &HashSet<String>, group: bool) -> Vec<BRow> {
    let mut rows = vec![BRow::Head];
    for (remote, key, name) in [(false, "local", "Local"), (true, "remote", "Remote")] {
        let mut own: Vec<(usize, &Branch)> = branches.iter().enumerate().filter(|(_, b)| b.remote == remote).collect();
        if own.is_empty() {
            continue;
        }
        own.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        rows.push(BRow::Section { key: key.into(), name });
        let mut open: Vec<&str> = Vec::new();
        for (index, b) in own {
            let parts: Vec<&str> = if group { b.name.split('/').collect() } else { vec![&b.name] };
            let folders = &parts[..parts.len() - 1];
            let common = open.iter().zip(folders).take_while(|(a, b)| a == b).count();
            open.truncate(common);
            for (i, f) in folders.iter().enumerate().skip(common) {
                open.push(f);
                rows.push(BRow::Folder {
                    key: format!("{key}/{}", folders[..=i].join("/")),
                    name: (*f).into(),
                    depth: i + 1,
                });
            }
            rows.push(BRow::Branch { index, name: parts[parts.len() - 1].into(), depth: folders.len() + 1 });
        }
    }
    let mut hidden_below: Option<usize> = None;
    rows.into_iter()
        .filter(|row| {
            let (depth, key) = match row {
                BRow::Head => return true,
                BRow::Section { key, .. } => (0, Some(key)),
                BRow::Folder { key, depth, .. } => (*depth, Some(key)),
                BRow::Branch { depth, .. } => (*depth, None),
            };
            if hidden_below.is_some_and(|d| depth > d) {
                return false;
            }
            hidden_below = key.filter(|k| collapsed.contains(*k)).map(|_| depth);
            true
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FilterKind {
    Branch,
    User,
    Date,
}

enum Menu {
    Branch(Box<Branch>, Point<Pixels>),
    PickedBranches(Point<Pixels>),
    BranchesView(Point<Pixels>),
    Containing(Point<Pixels>),
    Filter(FilterKind, Point<Pixels>),
    Commit(String, Point<Pixels>),
    /// The picked changed files of a commit that still exist in it.
    Files(Vec<PathBuf>, Point<Pixels>),
    Sort(Point<Pixels>),
    View(Point<Pixels>),
    Column(Col, Point<Pixels>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Col {
    Author,
    Date,
    Hash,
    Signature,
    Checks,
    Pipelines,
}

impl Col {
    fn title(self) -> &'static str {
        match self {
            Col::Author => "Author",
            Col::Date => "Date",
            Col::Hash => "Hash",
            Col::Signature => "Signature",
            Col::Checks => "GitHub Commit Checks",
            Col::Pipelines => "GitLab Pipelines",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Col::Author => "git-resize-author",
            Col::Date => "git-resize-date",
            Col::Hash => "git-resize-hash",
            Col::Signature => "git-resize-signature",
            Col::Checks => "git-resize-checks",
            Col::Pipelines => "git-resize-pipelines",
        }
    }

    fn default_width(self) -> f32 {
        match self {
            Col::Author => 130.,
            Col::Date => 140.,
            Col::Hash => 72.,
            Col::Signature => 100.,
            Col::Checks | Col::Pipelines => 44.,
        }
    }
}

struct PaneCache {
    version: u64,
    collapsed: HashSet<String>,
    group: bool,
    list: Rc<Vec<Branch>>,
    rows: Rc<Vec<BRow>>,
}

const MIN_COL: f32 = 40.;
const MAX_COL: f32 = 800.;

struct ColDrag;

#[derive(Clone, Copy)]
struct ColResize {
    start_x: f32,
    col: Col,
    start_w: f32,
    prev: Option<(Col, f32)>,
}

struct Ghost;

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

const DATE_PRESETS: [(&str, u32); 4] =
    [("Last 24 Hours", 1), ("Last 7 Days", 7), ("Last 30 Days", 30), ("Last Year", 365)];

pub struct LogPanel {
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    scroll: UniformListScrollHandle,
    text: Entity<InputState>,
    paths: Entity<InputState>,
    paths_open: bool,
    /// Commits picked with cmd/ctrl-click or shift-click next to the one shown.
    picks: Vec<String>,
    /// Branches picked with cmd/ctrl-click in the Branches pane.
    branch_picks: Vec<String>,
    view: ViewOptions,
    chooser: Option<view::Chooser>,
    /// The commit whose containing branches are all shown.
    containing_open: Option<String>,
    file_picks: view::FilePicks,
    files_focus: FocusHandle,
    range_open: bool,
    range_error: Option<&'static str>,
    from: Entity<InputState>,
    to: Entity<InputState>,
    collapsed: HashSet<String>,
    /// The rows of the branches pane, rebuilt when the branches or the folded folders change.
    pane: Option<PaneCache>,
    menu: Option<Menu>,
    author_width: f32,
    date_width: f32,
    hash_width: f32,
    show_hash: bool,
    signature_width: f32,
    show_signature: bool,
    checks_width: f32,
    show_checks: bool,
    /// Check state per commit, asked for the rows on screen; dropped with the log it was read for.
    checks: checks::Cache,
    checks_remotes: Option<Vec<ide_vcs::Remote>>,
    checks_timer: Option<Task<()>>,
    checks_epoch: u64,
    checks_sender: Option<ChecksSender>,
    pipelines_width: f32,
    /// The GitLab Pipelines column; shown only while an account serves a remote of the project.
    show_pipelines: bool,
    gitlab: Option<(Entity<crate::gitlab::GitLab>, Subscription)>,
    gitlab_linked: bool,
    pipelines: crate::gitlab::commit_status::CommitPipelines,
    /// Verification code per commit, asked for the rows on screen; dropped with the log it was read for.
    signatures: std::collections::HashMap<String, String>,
    signatures_asked: HashSet<String>,
    signatures_epoch: u64,
    /// The order of the columns right of the subject; hidden ones keep their place.
    order: Vec<Col>,
    resize: Option<ColResize>,
    debounce: Option<Task<()>>,
    users_asked: bool,
    browser: Option<Entity<RevisionBrowser>>,
    show_author: bool,
    show_date: bool,
    /// "Not Cherry-Picked Commits": on, and the ids not yet picked once the host has answered.
    cherry_on: bool,
    cherry: Option<HashSet<String>>,
    cherry_serial: u32,
    worktrees: Entity<super::WorktreesView>,
    _subscriptions: Vec<Subscription>,
}

/// Menu ids of the tag submenus: Delete Tag of tag `i` is `TAG_DELETE + i`, Push to remote `r` is [`tag_push`].
const TAG_DELETE: usize = 200;
const TAG_PUSH: usize = 1000;
const TAG_REMOTES: usize = 32;
/// Rows from here on are the plugins'.
const PLUGIN: usize = 1_000_000;

fn tag_push(tag: usize, remote: usize) -> usize {
    TAG_PUSH + tag * TAG_REMOTES + remote
}

impl LogPanel {
    pub fn new(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_keys(cx);
        let text = cx.new(|cx| InputState::new(window, cx).placeholder("Text or hash"));
        let paths = cx.new(|cx| InputState::new(window, cx).placeholder("Paths, relative to the repository"));
        let from = cx.new(|cx| InputState::new(window, cx).placeholder("From YYYY-MM-DD"));
        let to = cx.new(|cx| InputState::new(window, cx).placeholder("To YYYY-MM-DD"));
        let subscriptions = vec![
            cx.subscribe(&from, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_range(cx);
                }
            }),
            cx.subscribe(&to, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_range(cx);
                }
            }),
            cx.observe(&git, |_, _, cx| cx.notify()),
            cx.subscribe_in(&git, window, |this, _, event: &GitEvent, window, cx| {
                if matches!(event, GitEvent::TextFilterCleared) {
                    this.debounce = None;
                    this.text.update(cx, |t, cx| t.set_value("", window, cx));
                }
            }),
            cx.subscribe(&text, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.debounce = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(300)).await;
                        this.update(cx, |this, cx| this.apply(|f, text, _| f.text = text, cx)).ok();
                    }));
                }
            }),
            cx.subscribe(&paths, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.paths_open = false;
                    this.apply(|f, _, v| f.set_paths((!v.is_empty()).then(|| v.to_owned()).into_iter().collect()), cx);
                }
            }),
        ];
        let worktrees = cx.new(|cx| super::WorktreesView::new(git.clone(), cx));
        let view = ViewOptions::load(git.read(cx));
        Self {
            branch_picks: Vec::new(),
            view,
            chooser: None,
            containing_open: None,
            file_picks: Default::default(),
            files_focus: cx.focus_handle(),
            worktrees,
            git,
            workspace,
            scroll: UniformListScrollHandle::new(),
            text,
            paths,
            paths_open: false,
            picks: Vec::new(),
            range_open: false,
            range_error: None,
            from,
            to,
            collapsed: HashSet::new(),
            pane: None,
            menu: None,
            browser: None,
            show_author: true,
            show_date: true,
            cherry_on: false,
            cherry: None,
            cherry_serial: 0,
            author_width: 130.,
            date_width: 140.,
            hash_width: 72.,
            show_hash: false,
            signature_width: 100.,
            show_signature: false,
            checks_width: 44.,
            show_checks: false,
            checks: Default::default(),
            checks_remotes: None,
            checks_timer: None,
            checks_epoch: 0,
            checks_sender: None,
            pipelines_width: 44.,
            show_pipelines: true,
            gitlab: None,
            gitlab_linked: false,
            pipelines: Default::default(),
            signatures: Default::default(),
            signatures_asked: HashSet::new(),
            signatures_epoch: 0,
            order: vec![Col::Author, Col::Date, Col::Hash, Col::Signature, Col::Checks, Col::Pipelines],
            resize: None,
            debounce: None,
            users_asked: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn text_input(&self) -> &Entity<InputState> {
        &self.text
    }

    pub fn scroll_to_row(&self, row: usize) {
        self.scroll.scroll_to_item(row, ScrollStrategy::Center);
    }

    /// Changes the filters from the field values and reloads the log.
    fn apply(&mut self, edit: impl FnOnce(&mut LogFilter, String, &str), cx: &mut Context<Self>) {
        let text = self.text.read(cx).value().to_string();
        let paths = self.paths.read(cx).value().trim().to_owned();
        let mut filter = self.git.read(cx).filter.clone();
        edit(&mut filter, text, &paths);
        self.git.update(cx, |g, cx| g.set_filter(filter, cx));
    }

    fn set_filter(&mut self, edit: impl FnOnce(&mut LogFilter), cx: &mut Context<Self>) {
        let mut filter = self.git.read(cx).filter.clone();
        edit(&mut filter);
        self.git.update(cx, |g, cx| g.set_filter(filter, cx));
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn filter_options(&self, kind: FilterKind, cx: &App) -> Vec<String> {
        let git = self.git.read(cx);
        match kind {
            FilterKind::Branch => git.branches.iter().map(|b| b.name.clone()).collect(),
            FilterKind::User => git.people(),
            FilterKind::Date => DATE_PRESETS.iter().map(|(l, _)| (*l).to_owned()).collect(),
        }
    }

    fn pick_filter(&mut self, kind: FilterKind, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let at = match self.menu.take() {
            Some(Menu::Filter(_, at)) => at,
            _ => Point::default(),
        };
        let options = self.filter_options(kind, cx);
        if id == options.len() + 1 && kind != FilterKind::Date {
            return self.open_chooser(kind == FilterKind::User, at, window, cx);
        }
        if id == options.len() + 1 {
            self.range_open = true;
            self.range_error = None;
            cx.notify();
            return;
        }
        let chosen = id.checked_sub(1).and_then(|i| options.get(i).cloned());
        self.set_filter(
            |f| match kind {
                FilterKind::Branch => f.set_branches(chosen.into_iter().collect()),
                FilterKind::User => f.set_authors(chosen.into_iter().collect()),
                FilterKind::Date => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0., |d| d.as_millis() as f64);
                    let preset = id.checked_sub(1).and_then(|i| DATE_PRESETS.get(i));
                    f.since_ms = preset.map(|(_, days)| now - f64::from(*days) * 86_400_000.);
                    f.until_ms = None;
                    f.date_label = preset.map(|(label, _)| (*label).to_owned());
                }
            },
            cx,
        );
    }

    /// The inline form of the web's "Filter by Date" dialog: From and To, `YYYY-MM-DD`, either may be empty.
    pub fn apply_range(&mut self, cx: &mut Context<Self>) {
        let (from, to) = (self.from.read(cx).value().to_string(), self.to.read(cx).value().to_string());
        match day_range(&from, &to) {
            Ok((after, before)) => {
                self.range_open = false;
                self.range_error = None;
                self.set_filter(
                    |f| {
                        f.since_ms = after;
                        f.until_ms = before;
                        f.date_label = Some(range_label(after, before));
                    },
                    cx,
                );
            }
            Err(e) => self.range_error = Some(e),
        }
        cx.notify();
    }

    pub fn range_error(&self) -> Option<&'static str> {
        self.range_error
    }

    pub fn range_inputs(&self) -> (&Entity<InputState>, &Entity<InputState>) {
        (&self.from, &self.to)
    }

    pub fn open_range(&mut self, cx: &mut Context<Self>) {
        self.range_open = true;
        self.range_error = None;
        cx.notify();
    }

    /// The commits an action of the menu applies to: the picked ones when `id` is among them.
    pub fn selection_of(&self, id: &str) -> Vec<String> {
        if self.picks.iter().any(|p| p == id) { self.picks.clone() } else { vec![id.to_owned()] }
    }

    pub fn pick(&mut self, id: String, shift: bool, toggle: bool, cx: &mut Context<Self>) {
        let (shown, ids): (Option<String>, Vec<String>) = {
            let g = self.git.read(cx);
            (g.selected.clone(), g.log.iter().map(|c| c.id.clone()).collect())
        };
        if toggle {
            if self.picks.is_empty() {
                self.picks.extend(shown);
            }
            match self.picks.iter().position(|p| *p == id) {
                Some(i) => {
                    self.picks.remove(i);
                }
                None => self.picks.push(id),
            }
        } else if let (true, Some(from)) = (shift, shown.and_then(|s| ids.iter().position(|i| *i == s))) {
            if let Some(to) = ids.iter().position(|i| *i == id) {
                self.picks = ids[from.min(to)..=from.max(to)].to_vec();
            }
        } else {
            self.picks.clear();
            self.git.update(cx, |g, cx| g.show_commit(id, cx));
        }
        cx.notify();
    }

    fn commit_rows(&self, id: &str, cx: &App) -> Vec<Row> {
        let many = self.selection_of(id).len() > 1;
        let git = self.git.read(cx);
        let commit = git.log.iter().find(|c| c.id == id);
        if git.shows_svn() {
            return vec![
                Row::item(0, "Copy Revision Number"),
                Row::Sep,
                Row::item(4, if many { "Reverse Merge Revisions" } else { "Reverse Merge Revision" }),
            ];
        }
        let on_head = git.branch_name();
        let heads: Vec<&String> = commit
            .map(|c| {
                c.refs
                    .iter()
                    .filter(|r| git.branches.iter().any(|b| !b.remote && !b.current && &b.name == *r))
                    .collect()
            })
            .unwrap_or_default();
        let short: String = id.chars().take(8).collect();
        let mut checkout: Vec<Row> = heads.iter().enumerate().map(|(i, b)| Row::data(100 + i, (*b).clone())).collect();
        checkout.push(Row::item(8, format!("Revision '{short}'")));
        let remotes: Vec<&str> = git.remotes.iter().map(|r| r.name.as_str()).take(TAG_REMOTES).collect();
        let tags: Vec<Row> = commit
            .map(|c| super::remotes::tags_of(&c.refs))
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, tag)| {
                let mut rows = vec![Row::item(TAG_DELETE + i, "Delete Tag\u{2026}")];
                if !remotes.is_empty() {
                    rows.push(Row::Sep);
                }
                rows.extend(
                    remotes.iter().enumerate().map(|(r, name)| Row::item(tag_push(i, r), format!("Push to {name}"))),
                );
                Row::Sub { label: format!("Tag '{tag}'"), rows }
            })
            .collect();
        let tag_rows = if tags.is_empty() || many { Vec::new() } else { [vec![Row::Sep], tags].concat() };
        let mut rows = vec![
            Row::item(0, "Copy Revision Number"),
            Row::item(15, "Copy Commit Message"),
            Row::item(1, "Cherry-Pick"),
            Row::Sep,
            Row::Sub { label: "Checkout".into(), rows: checkout },
            Row::item(2, "New Branch\u{2026}"),
            Row::Sep,
            Row::item(13, "Show Repository at Revision").when(!many),
            Row::item(3, "Reset Current Branch to Here\u{2026}"),
            Row::item(4, "Revert Commit"),
            Row::item(5, format!("Rebase '{}' onto Selected Commit\u{2026}", on_head.unwrap_or("HEAD")))
                .when(on_head.is_some()),
            Row::Sep,
            Row::item(9, "Create Patch\u{2026}"),
            Row::item(10, "New Tag\u{2026}"),
            Row::item(11, if many { "Drop Commits" } else { "Drop Commit" }),
            Row::item(12, "Squash Commits\u{2026}").when(many),
            Row::item(14, "Interactively Rebase from Here\u{2026}").when(!many && on_head.is_some()),
            Row::Sep,
            Row::item(6, "Go to Parent Commit").when(commit.is_some_and(|c| !c.parents.is_empty())),
            Row::item(7, "Go to Child Commit"),
        ];
        rows.extend(tag_rows);
        let entries = ui::git_menu(ui::GIT_LOG, &git.backend, cx);
        if !entries.is_empty() {
            rows.push(Row::Sep);
            rows.extend(ui::rows(&entries, PLUGIN));
        }
        rows
    }

    pub fn run_commit(&mut self, id: String, action: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let git = self.git.clone();
        let heads: Vec<String> = {
            let g = git.read(cx);
            g.log
                .iter()
                .find(|c| c.id == id)
                .map(|c| {
                    c.refs
                        .iter()
                        .filter(|r| g.branches.iter().any(|b| !b.remote && !b.current && &b.name == *r))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        match action {
            0 => cx.write_to_clipboard(ClipboardItem::new_string(id)),
            1 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.cherry_pick(ids, cx))
            }
            2 => git.update(cx, |g, cx| g.ask_new_branch(Some(id), window, cx)),
            3 => git.update(cx, |g, cx| g.confirm_reset(id, window, cx)),
            4 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.revert_commits(ids, cx))
            }
            5 => git.update(cx, |g, cx| g.confirm_rebase_onto(id, window, cx)),
            6 | 7 => {
                let target = {
                    let g = git.read(cx);
                    if action == 6 {
                        g.log.iter().find(|c| c.id == id).and_then(|c| c.parents.first().cloned())
                    } else {
                        g.log.iter().find(|c| c.parents.contains(&id)).map(|c| c.id.clone())
                    }
                };
                if let Some(target) = target {
                    if let Some(row) = git.read(cx).log.iter().position(|c| c.id == target) {
                        self.scroll.scroll_to_item(row, ScrollStrategy::Center);
                    }
                    git.update(cx, |g, cx| g.show_commit(target, cx));
                }
            }
            8 => git.update(cx, |g, cx| g.checkout(id, cx)),
            9 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.ask_patch(ids, window, cx))
            }
            10 => git.update(cx, |g, cx| g.ask_new_tag(id, window, cx)),
            11 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.drop_commits(ids, window, cx))
            }
            12 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.squash_commits(ids, window, cx))
            }
            15 => {
                let ids = self.selection_of(&id);
                git.update(cx, |g, cx| g.copy_messages(ids, cx))
            }
            14 => git.update(cx, |g, cx| g.interactive_rebase(id, window, cx)),
            13 => {
                let title = format!("Repository at {}", id.chars().take(8).collect::<String>());
                let browser = cx.new(|cx| RevisionBrowser::new(&git, id.clone(), window, cx));
                self.browser = Some(browser.clone());
                window.open_dialog(cx, move |dialog, _, _| dialog.title(title.clone()).child(browser.clone()));
            }
            n if n >= PLUGIN => {
                let ids = self.selection_of(&id);
                let git = git.read(cx);
                if let Some(entry) = ui::git_menu(ui::GIT_LOG, &git.backend, cx).get(n - PLUGIN) {
                    self.git.clone().update(cx, |g, cx| g.run_plugin_commits(entry, &ids, window, cx));
                }
            }
            n if n >= TAG_PUSH => {
                let (tag, remote) = ((n - TAG_PUSH) / TAG_REMOTES, (n - TAG_PUSH) % TAG_REMOTES);
                let g = git.read(cx);
                let tag =
                    g.log.iter().find(|c| c.id == id).and_then(|c| super::remotes::tags_of(&c.refs).get(tag).cloned());
                let remote = g.remotes.get(remote).map(|r| r.name.clone());
                if let (Some(tag), Some(remote)) = (tag, remote) {
                    git.update(cx, |g, cx| g.push_tag(tag, remote, cx));
                }
            }
            n if n >= TAG_DELETE => {
                let tag = git
                    .read(cx)
                    .log
                    .iter()
                    .find(|c| c.id == id)
                    .and_then(|c| super::remotes::tags_of(&c.refs).get(n - TAG_DELETE).cloned());
                if let Some(tag) = tag {
                    git.update(cx, |g, cx| g.confirm_delete_tag(tag, window, cx));
                }
            }
            n => {
                if let Some(branch) = heads.get(n - 100) {
                    let branch = branch.clone();
                    git.update(cx, |g, cx| g.checkout(branch, cx));
                }
            }
        }
        cx.notify();
    }

    fn graph_cell(&self, row: Option<graph::GraphRow>, head: bool, width: f32, cx: &App) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().w(px(width)).h(px(ROW)).flex_none().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let Some(row) = &row else { return };
                    let x = |lane: usize| bounds.origin.x + px(LANE / 2. + lane as f32 * LANE);
                    let (top, mid, bottom) =
                        (bounds.origin.y, bounds.origin.y + px(ROW / 2.), bounds.origin.y + px(ROW));
                    let mut line = |from: (Pixels, Pixels), to: (Pixels, Pixels), color: usize| {
                        let mut path = PathBuilder::stroke(px(1.4));
                        path.move_to(point(from.0, from.1));
                        path.line_to(point(to.0, to.1));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, graph::lane_color(color, &p));
                        }
                    };
                    for s in &row.up {
                        line((x(s.from), top), (x(s.to), mid), s.color);
                    }
                    for s in &row.down {
                        line((x(s.from), mid), (x(s.to), bottom), s.color);
                    }
                    let color = graph::lane_color(row.color, &p);
                    let circle = |r: f32, color: Hsla, window: &mut Window| {
                        let at = point(x(row.lane), mid);
                        window.paint_quad(
                            fill(Bounds::centered_at(at, size(px(2. * r), px(2. * r))), color).corner_radii(px(r)),
                        );
                    };
                    circle(if head { 5. } else { 3.8 }, color, window);
                    if head {
                        circle(3., p.island, window);
                        circle(1.8, color, window);
                    }
                },
            )
            .size_full(),
        )
    }

    fn chips(&self, refs: &[String], remotes: &HashSet<String>, cx: &App) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        graph::ref_labels(refs, remotes)
            .into_iter()
            .map(|l| {
                let color = match l.kind {
                    RefKind::Head => p.warning,
                    RefKind::Local => p.vcs_added,
                    RefKind::Remote => p.link,
                    RefKind::Tag => p.fg_subtle,
                };
                div()
                    .flex_none()
                    .h(px(CHIP))
                    .line_height(px(CHIP - 2.))
                    .px(px(5.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(color)
                    .text_color(color)
                    .text_size(metrics::fs_tiny())
                    .child(l.text)
                    .into_any_element()
            })
            .collect()
    }

    fn commit_row(
        &self,
        i: usize,
        graph_width: f32,
        remotes: &HashSet<String>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let git = self.git.read(cx);
        let c = git.log.get(i)?;
        let selected = git.selected.as_deref() == Some(c.id.as_str()) || self.picks.contains(&c.id);
        let head = c.refs.iter().any(|r| r == "HEAD");
        let cell = self.graph_cell(git.graph.get(i).cloned(), head, graph_width, cx);
        let chips = self.chips(&c.refs, remotes, cx);
        let (id, id_right) = (c.id.clone(), c.id.clone());
        let signature = self.signatures.get(&c.id).cloned();
        let check = self.checks.check(&c.id);
        let (summary, author, when, short) = (c.summary.clone(), c.author.clone(), date(c.time_ms), c.short_id.clone());
        Some(
            div()
                .id(("git-row", i))
                .w_full()
                .h(px(ROW))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .cursor_pointer()
                .when(selected, |d| d.bg(p.selected))
                .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                .when(self.cherry.as_ref().is_some_and(|unpicked| !unpicked.contains(&c.id)), |d| d.opacity(0.5))
                .child(cell)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(COMMIT_MIN))
                        .overflow_hidden()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            // A chip that does not fit wraps out of the row's height: it is left out whole, not cut.
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap(px(4.))
                                .content_start()
                                .h(px(CHIP))
                                .max_w(relative(0.7))
                                .overflow_hidden()
                                .children(chips),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(SUBJECT_MIN))
                                .truncate()
                                .debug_selector(move || format!("git-row-summary-{i}"))
                                .child(summary),
                        ),
                )
                .children(self.shown().into_iter().map(|col| {
                    if col == Col::Pipelines {
                        return crate::gitlab::commit_status::cell(i, self.width(col), self.pipelines.get(&id), cx);
                    }
                    if col == Col::Checks {
                        let cell = div().w(px(self.width(col))).flex_none().flex().items_center();
                        return match check {
                            Some(check) => cell
                                .id(("git-check", i))
                                .debug_selector(move || format!("git-check-{i}-{}", check.name()))
                                .child(icons::icon(check.icon(), metrics::ICON, cx))
                                .tooltip(theme::tooltip(check.label().to_owned()))
                                .into_any_element(),
                            None => cell.into_any_element(),
                        };
                    }
                    if col == Col::Signature {
                        let code = signature.as_deref().filter(|c| *c != "N");
                        let cell = div().w(px(self.width(col))).flex_none().flex().items_center();
                        return match code {
                            Some(code) => cell
                                .id(("git-signature", i))
                                .debug_selector(move || format!("git-sig-{i}"))
                                .child(icons::icon(
                                    match code {
                                        "G" => "success",
                                        "B" => "error",
                                        _ => "warning",
                                    },
                                    metrics::ICON,
                                    cx,
                                ))
                                .tooltip(theme::tooltip(signature_label(code).to_owned()))
                                .into_any_element(),
                            None => cell.into_any_element(),
                        };
                    }
                    let (text, color) = match col {
                        Col::Author => (author.clone(), p.fg),
                        Col::Date => (when.clone(), p.fg_muted),
                        Col::Hash => (short.clone(), p.fg_muted),
                        Col::Signature | Col::Checks | Col::Pipelines => unreachable!(),
                    };
                    div().w(px(self.width(col))).min_w_0().truncate().text_color(color).child(text).into_any_element()
                }))
                .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    let m = e.modifiers();
                    this.pick(id.clone(), m.shift, m.platform || m.control, cx)
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        this.menu = Some(Menu::Commit(id_right.clone(), e.position));
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }

    /// Asks for the verification of the commits in `range` that were not asked for yet (one batch, rows on screen only).
    fn ask_signatures(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if !self.show_signature {
            return;
        }
        let (epoch, ids) = {
            let g = self.git.read(cx);
            (g.graph_epoch, range.filter_map(|i| g.log.get(i)).map(|c| c.id.clone()).collect::<Vec<_>>())
        };
        if self.signatures_epoch != epoch {
            self.signatures.clear();
            self.signatures_asked.clear();
            self.signatures_epoch = epoch;
        }
        let wanted: Vec<String> = ids.into_iter().filter(|id| self.signatures_asked.insert(id.clone())).collect();
        if wanted.is_empty() {
            return;
        }
        let ask = wanted.clone();
        let task = self.git.read(cx).backend.call(cx, move |host, w| async move {
            vcs::vcs_log_details_batch(&host, &w, None, ask, ide_core::RequestId::next()).await
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                if this.signatures_epoch != epoch {
                    return;
                }
                match found {
                    Ok(details) => {
                        this.signatures.extend(wanted.into_iter().zip(details.into_iter().map(|d| d.signature)))
                    }
                    Err(_) => this.signatures.extend(wanted.into_iter().map(|id| (id, "E".to_owned()))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The window's GitLab side: the Pipelines column is shown while an account serves a remote.
    pub fn set_gitlab(&mut self, gitlab: Entity<crate::gitlab::GitLab>, cx: &mut Context<Self>) {
        let sub = cx.observe(&gitlab, |this, gitlab, cx| {
            let linked = gitlab.read(cx).link.is_some();
            if linked != this.gitlab_linked {
                this.gitlab_linked = linked;
                this.pipelines = Default::default();
                cx.notify();
            }
        });
        self.gitlab_linked = gitlab.read(cx).link.is_some();
        self.gitlab = Some((gitlab, sub));
        cx.notify();
    }

    /// Whether the GitLab Pipelines column is on screen.
    pub fn shows_pipelines(&self) -> bool {
        self.is_shown(Col::Pipelines)
    }

    pub fn commit_pipeline(&self, sha: &str) -> Option<&ide_gitlab::CommitPipeline> {
        self.pipelines.get(sha)
    }

    /// Asks GitLab for the pipelines of the commits in `range` that have no fresh answer.
    fn ask_pipelines(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if !self.is_shown(Col::Pipelines) {
            return;
        }
        let Some(gitlab) = self.gitlab.as_ref().map(|(g, _)| g.clone()) else { return };
        let (epoch, ids) = {
            let g = self.git.read(cx);
            (g.graph_epoch, range.filter_map(|i| g.log.get(i)).map(|c| c.id.clone()).collect::<Vec<_>>())
        };
        let wanted = self.pipelines.want(epoch, ids, std::time::Instant::now());
        if wanted.is_empty() {
            return;
        }
        let task = crate::gitlab::commit_status::fetch(&gitlab, wanted.clone(), cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pipelines.finish(epoch, wanted, result, std::time::Instant::now());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `text` with its GitLab references (`#12`, `!4`, when an account serves a remote) and its Issue
    /// Navigation matches as links.
    fn linked(&self, id: &'static str, text: String, cx: &App) -> AnyElement {
        let issues = self.git.read(cx).backend().effective().vcs.issue_navigation;
        match &self.gitlab {
            Some((gitlab, _)) => crate::gitlab::references::linked_text(id, text, gitlab, &issues, cx),
            None => crate::issuelinks::linked_text(id, text, &issues, cx),
        }
    }

    /// Replaces `gh api` as the way the checks are read.
    pub fn set_checks_sender(&mut self, sender: ChecksSender) {
        self.checks_sender = Some(sender);
    }

    /// Queues the checks of the commits in `range` that have no fresh answer (rows on screen only).
    fn ask_checks(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if !self.show_checks {
            return;
        }
        let (epoch, ids) = {
            let g = self.git.read(cx);
            (g.graph_epoch, range.filter_map(|i| g.log.get(i)).map(|c| c.id.clone()).collect::<Vec<_>>())
        };
        if self.checks_epoch != epoch {
            self.checks.clear();
            self.checks_remotes = None;
            self.checks_epoch = epoch;
        }
        self.checks.want(ids, std::time::Instant::now());
        self.pump_checks(cx);
    }

    /// Sends the queue after a 40 ms pause, so rows scrolled in together share a request.
    fn pump_checks(&mut self, cx: &mut Context<Self>) {
        if self.checks_timer.is_some() || !self.checks.has_work() {
            return;
        }
        self.checks_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(40)).await;
            this.update(cx, |this, cx| {
                this.checks_timer = None;
                this.send_checks(cx);
            })
            .ok();
        }));
    }

    fn send_checks(&mut self, cx: &mut Context<Self>) {
        let Some(ids) = self.checks.next_batch() else { return };
        let (epoch, sender, cached) = (self.checks_epoch, self.checks_sender.clone(), self.checks_remotes.clone());
        let ask = ids.clone();
        let task = self.git.read(cx).backend.call_trusted(cx, move |host, w| async move {
            let remotes = match cached {
                Some(remotes) => remotes,
                None => vcs::vcs_remotes(&host, &w, None).await.unwrap_or_default(),
            };
            let wanted: Vec<&String> = ask.iter().collect();
            let found = match sender {
                Some(send) => checks::fetch(&remotes, &wanted, &*send),
                None => {
                    let handle = tokio::runtime::Handle::current();
                    let send = |body: String| {
                        let request = ide_github::GhApiRequest {
                            method: "POST".into(),
                            endpoint: "graphql".into(),
                            body: Some(body),
                            paginate: false,
                            host: None,
                        };
                        handle.block_on(ide_host::ops::github::gh_api(&host, &w, None, request))
                    };
                    tokio::task::block_in_place(|| checks::fetch(&remotes, &wanted, &send))
                }
            };
            Ok((remotes, found))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.checks_epoch == epoch {
                    let n = ids.len();
                    let (remotes, found) = match result {
                        Ok((remotes, found)) => (Some(remotes), found),
                        Err(_) => (None, vec![None; n]),
                    };
                    this.checks_remotes = remotes.or(this.checks_remotes.take());
                    this.checks.finish(ids, found, std::time::Instant::now());
                } else {
                    this.checks.release();
                }
                this.pump_checks(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn width(&self, col: Col) -> f32 {
        match col {
            Col::Author => self.author_width,
            Col::Date => self.date_width,
            Col::Hash => self.hash_width,
            Col::Signature => self.signature_width,
            Col::Checks => self.checks_width,
            Col::Pipelines => self.pipelines_width,
        }
    }

    fn set_width(&mut self, col: Col, width: f32) {
        match col {
            Col::Author => self.author_width = width,
            Col::Date => self.date_width = width,
            Col::Hash => self.hash_width = width,
            Col::Signature => self.signature_width = width,
            Col::Checks => self.checks_width = width,
            Col::Pipelines => self.pipelines_width = width,
        }
    }

    fn is_shown(&self, col: Col) -> bool {
        match col {
            Col::Author => self.show_author,
            Col::Date => self.show_date,
            Col::Hash => self.show_hash,
            Col::Signature => self.show_signature,
            Col::Checks => self.show_checks,
            Col::Pipelines => self.show_pipelines && self.gitlab_linked,
        }
    }

    fn shown(&self) -> Vec<Col> {
        self.order.iter().copied().filter(|c| self.is_shown(*c)).collect()
    }

    pub fn width_of(&self, title: &str) -> Option<f32> {
        [Col::Author, Col::Date, Col::Hash, Col::Signature, Col::Checks, Col::Pipelines]
            .into_iter()
            .find(|c| c.title() == title)
            .map(|c| self.width(c))
    }

    /// The titles of the columns shown, left to right.
    pub fn columns(&self) -> Vec<&'static str> {
        self.shown().into_iter().map(Col::title).collect()
    }

    fn move_column(&mut self, col: Col, right: bool) {
        let shown = self.shown();
        let Some(at) = shown.iter().position(|c| *c == col) else { return };
        let Some(over) = (if right { at.checked_add(1) } else { at.checked_sub(1) }).and_then(|i| shown.get(i)) else {
            return;
        };
        let (a, b) = (self.order.iter().position(|c| *c == col), self.order.iter().position(|c| c == over));
        if let Some((a, b)) = a.zip(b) {
            self.order.swap(a, b);
        }
    }

    fn handle(&self, col: Col, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.width(col);
        let shown = self.shown();
        let prev = shown
            .iter()
            .position(|c| *c == col)
            .and_then(|i| i.checked_sub(1))
            .map(|i| (shown[i], self.width(shown[i])));
        div()
            .id(col.id())
            .absolute()
            .left(px(-6.))
            .top_0()
            .h_full()
            .w(px(6.))
            .debug_selector(move || col.id().to_owned())
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, _| {
                    this.resize = Some(ColResize { start_x: f32::from(e.position.x), col, start_w: width, prev })
                }),
            )
            .on_drag(ColDrag, |_, _, _, cx| cx.new(|_| Ghost))
    }

    fn header(&self, graph_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .id("git-log-header")
            .h(px(ROW))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .border_b_1()
            .border_color(p.border)
            .text_color(p.fg_muted)
            .text_size(metrics::fs_small())
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<ColDrag>, _, cx| {
                let Some(ColResize { start_x, col, start_w, prev }) = this.resize else { return };
                let dx = f32::from(e.event.position.x) - start_x;
                match prev {
                    Some((left, left_w)) => {
                        let new_left = (left_w + dx).clamp(MIN_COL, MAX_COL);
                        this.set_width(left, new_left);
                        this.set_width(col, (start_w - (new_left - left_w)).clamp(MIN_COL, MAX_COL));
                    }
                    None => this.set_width(col, (start_w - dx).clamp(MIN_COL, MAX_COL)),
                }
                cx.notify();
            }))
            .child(div().w(px(graph_width)).flex_none())
            .child(div().flex_1().min_w(px(COMMIT_MIN)).child("Commit"))
            .children(self.shown().into_iter().map(|col| {
                div()
                    .id(col.id().replace("resize", "col"))
                    .debug_selector(move || col.id().replace("resize", "col"))
                    .relative()
                    .w(px(self.width(col)))
                    .h_full()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .when(!matches!(col, Col::Author | Col::Date | Col::Hash), |d| d.flex_none())
                    .child(div().min_w_0().truncate().child(col.title()))
                    .child(self.handle(col, cx))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.menu = Some(Menu::Column(col, e.position));
                            cx.notify();
                        }),
                    )
            }))
    }

    fn filter_button(
        &self,
        id: &'static str,
        label: &'static str,
        value: Option<String>,
        kind: FilterKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let on = value.is_some();
        Button::new(id)
            .ghost()
            .small()
            .selected(on)
            .max_w(px(220.))
            .label(value.map_or_else(|| label.to_owned(), |v| format!("{label}: {v}")))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                let at = e.position();
                if kind == FilterKind::User {
                    this.git.update(cx, |g, cx| g.want_users(cx));
                }
                this.menu = Some(Menu::Filter(kind, point(at.x, at.y + px(8.))));
                cx.notify();
            }))
    }

    fn filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let f = self.git.read(cx).filter.clone();
        let since = f.date_label.clone();
        let (compare, info) = {
            let g = self.git.read(cx);
            (g.compare.clone(), g.update_info.clone())
        };
        let ranged = compare.is_some() || info.is_some();
        let range_row = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(28.))
            .overflow_hidden()
            .debug_selector(|| "git-range-bar".to_owned())
            .border_b_1()
            .border_color(p.border)
            .when_some(info, |d, (range, count)| {
                d.child(
                    Button::new("git-update-info")
                        .ghost()
                        .small()
                        .selected(f.range.as_deref() == Some(range.as_str()))
                        .label(format!("Update Info: {count} {}", if count == 1 { "commit" } else { "commits" }))
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.show_update_info(cx)))),
                )
                .child(
                    Button::new("git-update-info-close")
                        .ghost()
                        .small()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.end_update_info(cx)))),
                )
            })
            .when_some(compare, |d, (other, current)| {
                let incoming = f.range.as_deref() == Some(format!("{current}..{other}").as_str());
                d.child(
                    Button::new("git-compare-in")
                        .ghost()
                        .small()
                        .selected(incoming)
                        .label(format!("In {other}, not in {current}"))
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.compare_side(true, cx)))),
                )
                .child(
                    Button::new("git-compare-out")
                        .ghost()
                        .small()
                        .selected(!incoming)
                        .label(format!("In {current}, not in {other}"))
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.compare_side(false, cx)))),
                )
                .child(
                    Button::new("git-compare-close")
                        .ghost()
                        .small()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.end_compare(cx)))),
                )
                .child(
                    div().debug_selector(|| "git-compare-diff".to_owned()).child(
                        Button::new("git-compare-diff").ghost().small().label("Show Branch Diff").on_click(
                            cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.show_branch_diff(cx))),
                        ),
                    ),
                )
            });
        let bar = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(32.))
            // In a narrow window the last buttons are reached by scrolling.
            .id("git-filter-bar")
            .overflow_x_scroll()
            .debug_selector(|| "git-filter-bar".to_owned())
            .border_b_1()
            .border_color(p.border)
            .child(div().flex_1().min_w(px(110.)).child(Input::new(&self.text)))
            .child(
                Button::new("git-filter-regex")
                    .ghost()
                    .small()
                    .selected(f.regex)
                    .label(".*")
                    .on_click(cx.listener(|this, _, _, cx| this.apply_toggle(true, cx))),
            )
            .child(
                Button::new("git-filter-case")
                    .ghost()
                    .small()
                    .selected(f.match_case)
                    .label("Cc")
                    .on_click(cx.listener(|this, _, _, cx| this.apply_toggle(false, cx))),
            )
            .child(self.filter_button("git-filter-branch", "Branch", joined(f.branches()), FilterKind::Branch, cx))
            .child(self.filter_button("git-filter-user", "User", joined(f.authors()), FilterKind::User, cx))
            .child(self.filter_button("git-filter-date", "Date", since, FilterKind::Date, cx))
            .child(
                div().debug_selector(|| "git-filter-paths".to_owned()).child(
                    Button::new("git-filter-paths")
                        .ghost()
                        .small()
                        .selected(f.path.is_some())
                        .label("Paths")
                        .when_some(f.path.clone(), |b, first| {
                            b.tooltip(std::iter::once(first).chain(f.more_paths.clone()).collect::<Vec<_>>().join("\n"))
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.paths_open = !this.paths_open;
                            if this.paths_open {
                                this.paths.update(cx, |i, cx| i.focus(window, cx));
                            }
                            cx.notify();
                        })),
                ),
            )
            .when(self.paths_open, |d| d.child(div().w(px(160.)).child(Input::new(&self.paths))))
            .child(div().flex_1())
            .child(
                Button::new("git-filter-refresh")
                    .ghost()
                    .small()
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("git-filter-cherry")
                    .ghost()
                    .small()
                    .label("Cherry-Pick")
                    .disabled(self.git.read(cx).selected.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ids = this.git.read(cx).selected.iter().cloned().collect::<Vec<_>>();
                        let ids = ids.first().map(|id| this.selection_of(id)).unwrap_or_default();
                        this.git.update(cx, |g, cx| g.cherry_pick(ids, cx));
                    })),
            )
            .child(Button::new("git-filter-sort").ghost().small().label("Sort").on_click(cx.listener(
                |this, e: &ClickEvent, _, cx| {
                    let at = e.position();
                    this.menu = Some(Menu::Sort(point(at.x, at.y + px(8.))));
                    cx.notify();
                },
            )))
            .child(Button::new("git-filter-view").ghost().small().label("View").on_click(cx.listener(
                |this, e: &ClickEvent, _, cx| {
                    let at = e.position();
                    this.menu = Some(Menu::View(point(at.x, at.y + px(8.))));
                    cx.notify();
                },
            )))
            .when(self.range_open, |d| {
                d.child(div().w(px(120.)).child(Input::new(&self.from)))
                    .child(div().w(px(120.)).child(Input::new(&self.to)))
                    .child(
                        Button::new("git-filter-range-ok")
                            .ghost()
                            .small()
                            .label("OK")
                            .on_click(cx.listener(|this, _, _, cx| this.apply_range(cx))),
                    )
                    .when_some(self.range_error, |d, e| {
                        d.child(div().text_color(p.danger).debug_selector(|| "git-range-error".to_owned()).child(e))
                    })
            });
        div().flex_none().flex().flex_col().when(ranged, |d| d.child(range_row)).child(bar)
    }

    pub fn pick_sort(&mut self, id: usize, cx: &mut Context<Self>) {
        self.menu = None;
        self.set_filter(
            |f| match id {
                0 => f.order = LogOrder::Date,
                1 => f.order = LogOrder::Topo,
                2 => f.order = LogOrder::Standard,
                3 => f.first_parent = !f.first_parent,
                _ => f.no_merges = !f.no_merges,
            },
            cx,
        );
        cx.notify();
    }

    pub fn pick_view(&mut self, id: usize, cx: &mut Context<Self>) {
        self.menu = None;
        match id {
            0 => self.show_author = !self.show_author,
            1 => self.show_date = !self.show_date,
            3 => self.show_hash = !self.show_hash,
            4 => self.show_signature = !self.show_signature,
            5 => self.show_checks = !self.show_checks,
            6 => self.show_pipelines = !self.show_pipelines,
            _ => self.set_cherry(!self.cherry_on, cx),
        }
        cx.notify();
    }

    fn pick_column(&mut self, col: Col, id: usize, cx: &mut Context<Self>) {
        self.menu = None;
        match id {
            0 | 1 => self.move_column(col, id == 1),
            2 => self.set_width(col, col.default_width()),
            _ => match col {
                Col::Author => self.show_author = false,
                Col::Date => self.show_date = false,
                Col::Hash => self.show_hash = false,
                Col::Signature => self.show_signature = false,
                Col::Checks => self.show_checks = false,
                Col::Pipelines => self.show_pipelines = false,
            },
        }
        cx.notify();
    }

    pub fn commit_menu_labels(&self, id: &str, cx: &App) -> Vec<String> {
        fn labels(rows: &[Row], out: &mut Vec<String>) {
            for row in rows {
                match row {
                    Row::Item { label, .. } => out.push(label.clone()),
                    Row::Sub { rows, .. } => labels(rows, out),
                    Row::Sep => {}
                }
            }
        }
        let mut out = Vec::new();
        labels(&self.commit_rows(id, cx), &mut out);
        out
    }

    pub fn revision_browser(&self) -> Option<&Entity<RevisionBrowser>> {
        self.browser.as_ref()
    }

    pub fn show_columns(&self) -> (bool, bool) {
        (self.show_author, self.show_date)
    }

    pub fn cherry_unpicked(&self) -> Option<&HashSet<String>> {
        self.cherry.as_ref()
    }

    /// Dims the commits already on the current branch; the source is the branch the log is filtered to.
    pub fn set_cherry(&mut self, on: bool, cx: &mut Context<Self>) {
        self.cherry_on = on;
        self.cherry = None;
        self.cherry_serial += 1;
        if !on {
            return;
        }
        let source = self.git.read(cx).filter.branch.clone().unwrap_or_else(|| "HEAD".into());
        let (serial, request) = (self.cherry_serial, ide_core::RequestId::next());
        let backend = self.git.read(cx).backend.clone();
        let task = backend.call(cx, move |host, w| async move {
            ide_host::ops::vcs::vcs_not_cherry_picked(&host, &w, None, source, "HEAD".into(), request).await
        });
        cx.spawn(async move |this, cx| {
            let ids = task.await.ok().flatten();
            this.update(cx, |this, cx| {
                if this.cherry_serial == serial {
                    this.cherry = ids.map(|ids| ids.into_iter().collect());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Reloads the status, the branches and the log.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.git.update(cx, |g, cx| {
            g.refresh_roots(cx);
            g.reload_log(cx);
        });
        if self.cherry_on {
            self.set_cherry(true, cx);
        }
    }

    pub fn focus_text(&self, window: &mut Window, cx: &mut App) {
        self.text.update(cx, |i, cx| i.focus(window, cx));
    }

    fn apply_toggle(&mut self, regex: bool, cx: &mut Context<Self>) {
        self.set_filter(
            |f| {
                if regex {
                    f.regex = !f.regex;
                } else {
                    f.match_case = !f.match_case;
                }
            },
            cx,
        );
    }

    fn commit_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let git = self.git.read(cx);
        let (count, empty) = (git.log.len(), git.log.is_empty());
        let graph_width = git.graph.iter().map(|r| r.width).max().unwrap_or(1).max(1) as f32 * LANE;
        let p = *theme::palette(cx);
        let list = uniform_list(
            "git-log-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let (more, len) = {
                    let g = this.git.read(cx);
                    (g.log_more, g.log.len())
                };
                if more && range.end + 10 >= len {
                    this.git.update(cx, |g, cx| g.load_log(false, cx));
                }
                let remotes: HashSet<String> =
                    this.git.read(cx).branches.iter().filter(|b| b.remote).map(|b| b.name.clone()).collect();
                this.ask_signatures(range.clone(), cx);
                this.ask_checks(range.clone(), cx);
                this.ask_pipelines(range.clone(), cx);
                range.filter_map(|i| this.commit_row(i, graph_width, &remotes, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0();
        div()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .debug_selector(|| "git-log-column".to_owned())
            .child(self.filter_bar(cx))
            .child(self.header(graph_width, cx))
            .child(if empty {
                div().p_2().text_color(p.fg_muted).child("No commits").into_any_element()
            } else {
                list.into_any_element()
            })
    }

    fn branches(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (active, version) = {
            let git = self.git.read(cx);
            (git.filter.branches(), git.branches_version)
        };
        let stale = self.pane.as_ref().is_none_or(|c| {
            c.version != version || c.collapsed != self.collapsed || c.group != self.view.group_by_directory
        });
        if stale {
            let list = self.git.read(cx).branches.clone();
            let rows = branch_rows(&list, &self.collapsed, self.view.group_by_directory);
            self.pane = Some(PaneCache {
                version,
                collapsed: self.collapsed.clone(),
                group: self.view.group_by_directory,
                list: Rc::new(list),
                rows: Rc::new(rows),
            });
        }
        let cache = self.pane.as_ref().expect("the pane cache was just filled");
        let (list, rows) = (cache.list.clone(), cache.rows.clone());
        let count = rows.len();
        let rows_list = uniform_list(
            "git-bpane",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range.map(|n| this.branch_row(n, &rows[n], &list, &active, p, cx)).collect()
            }),
        )
        .flex_1()
        .min_h_0();
        let (fetching, git) = (self.git.read(cx).busy.is_some(), self.git.clone());
        let fetch = crate::find::icon_button(
            "git-fetch",
            "git-fetch",
            if fetching { "Fetching\u{2026}" } else { "Fetch" }.into(),
            false,
            cx,
        )
        .debug_selector(|| "git-fetch".to_owned())
        .when(fetching, |d| d.opacity(0.5))
        .when(!fetching, |d| d.on_click(move |_, _, cx| git.update(cx, Git::fetch)));
        div()
            .id("git-branches")
            .flex()
            .flex_col()
            .w(relative(0.18))
            .min_w(px(120.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(p.border)
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .px_1()
                    .h(px(ROW))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        crate::find::icon_button(
                            "git-branches-group",
                            "folder",
                            crate::locale::text("Group by Directory").into(),
                            self.view.group_by_directory,
                            cx,
                        )
                        .debug_selector(|| "git-branches-group".to_owned())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_view(|v| v.group_by_directory = !v.group_by_directory, cx)
                        })),
                    )
                    .child(fetch)
                    .child(
                        crate::find::icon_button(
                            "git-branches-view",
                            "more",
                            crate::locale::text("View Options").into(),
                            false,
                            cx,
                        )
                        .debug_selector(|| "git-branches-view".to_owned())
                        .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                            this.menu = Some(Menu::BranchesView(e.position()));
                            cx.notify();
                        })),
                    ),
            )
            .children(self.repositories(p, cx))
            .child(rows_list)
    }

    /// The repositories of the project when it has submodules: each one's folder and the branch it is on.
    fn repositories(&self, p: theme::Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let labels = self.git.read(cx).repository_labels();
        if labels.len() < 2 {
            return None;
        }
        let rows = labels.into_iter().enumerate().map(|(i, (name, head))| {
            div()
                .id(("git-bpane-repo", i))
                .h(px(24.))
                .pl(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(crate::icons::icon("folder", px(14.), cx))
                .child(div().truncate().child(name))
                .child(div().flex_none().text_color(p.fg_muted).child(head))
        });
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(p.border)
                .debug_selector(|| "git-bpane-repositories".to_owned())
                .child(
                    div().h(px(24.)).pl(px(4.)).flex().items_center().text_color(p.fg_secondary).child("Repositories"),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    fn branch_row(
        &self,
        n: usize,
        row: &BRow,
        list: &[Branch],
        active: &[String],
        p: theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = div()
            .id(("git-bpane", n))
            .w_full()
            .h(px(24.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .cursor_pointer();
        let lit = |name: &str| {
            if self.branch_picks.is_empty() {
                active.iter().any(|a| a == name)
            } else {
                self.branch_picks.iter().any(|a| a == name)
            }
        };
        match row.clone() {
            BRow::Head => {
                let on = lit("HEAD");
                base.pl(px(8.))
                    .when(on, |d| d.bg(p.selected))
                    .hover(|d| d.bg(p.hover))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("HEAD (Current Branch)")
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.click_branch("HEAD".into(), e, cx)))
                    .into_any_element()
            }
            BRow::Section { key, name } => self.group_row(base, key, name.to_owned(), 0, cx),
            BRow::Folder { key, name, depth } => self.group_row(base, key, name, depth, cx),
            BRow::Branch { index, name, depth } => {
                let b = &list[index];
                let full = b.name.clone();
                let on = lit(&full);
                let current = b.current;
                let menu_branch = b.clone();
                let selector = format!("git-branch-{full}");
                base.pl(px(8. + 14. * depth as f32))
                    .debug_selector(move || selector.clone())
                    .when(on, |d| d.bg(p.selected))
                    .hover(|d| d.bg(p.hover))
                    .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(crate::icons::icon(
                        if current { "current-branch-label" } else { "branch-label" },
                        px(14.),
                        cx,
                    ))
                    .child(div().truncate().child(name))
                    // A local branch says which branch it tracks.
                    .when(!b.remote, |d| match b.upstream.clone() {
                        Some(upstream) => d.tooltip(theme::tooltip_raw(upstream)),
                        None => d.tooltip(theme::tooltip("No tracking branch")),
                    })
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| this.click_branch(full.clone(), e, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.menu =
                                Some(if this.branch_picks.len() > 1 && this.branch_picks.contains(&menu_branch.name) {
                                    Menu::PickedBranches(e.position)
                                } else {
                                    this.branch_picks.clear();
                                    Menu::Branch(Box::new(menu_branch.clone()), e.position)
                                });
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            }
        }
    }

    fn group_row(
        &self,
        base: Stateful<Div>,
        key: String,
        name: String,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = !self.collapsed.contains(&key);
        let p = *theme::palette(cx);
        base.pl(px(4. + 14. * depth as f32))
            .hover(|d| d.bg(p.hover))
            .text_color(p.fg_secondary)
            .child(if open { "\u{25BE}" } else { "\u{25B8}" })
            .child(div().truncate().child(name))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&key) {
                    this.collapsed.insert(key.clone());
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let git = self.git.read(cx);
        let pane = div()
            .id("git-details")
            .w(relative(0.28))
            .min_w(relative(0.15))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .debug_selector(|| "git-details-pane".to_owned())
            .border_l_1()
            .border_color(p.border)
            .p_2();
        let Some(c) = git.selected.as_ref().and_then(|id| git.log.iter().find(|c| &c.id == id)).cloned() else {
            return pane.text_color(p.fg_muted).child("Select a commit to view details");
        };
        let remotes: HashSet<String> = git.branches.iter().filter(|b| b.remote).map(|b| b.name.clone()).collect();
        let mut files = git.commit_files.clone();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut dir = String::new();
        let mut file_rows = Vec::new();
        let base = git.root().map(Path::to_path_buf).unwrap_or_default();
        let chain: Vec<ChainFile> = files
            .iter()
            .map(|f| ChainFile { path: base.join(&f.path), old: f.old_path.as_ref().map(|o| base.join(o)) })
            .collect();
        for (n, f) in files.iter().enumerate() {
            let (parent, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
            if parent != dir || file_rows.is_empty() && !parent.is_empty() {
                dir = parent.to_owned();
                if !parent.is_empty() {
                    file_rows.push((format!("{parent}/"), None));
                }
            }
            file_rows.push((
                if parent.is_empty() { String::new() } else { "  ".into() },
                Some((
                    match f.old_path.as_deref().filter(|o| *o != f.path) {
                        Some(old) => match old.rsplit_once('/') {
                            Some((dir, old)) if dir == parent => format!("{old} -> {name}"),
                            None if parent.is_empty() => format!("{old} -> {name}"),
                            _ => format!("{old} -> {}", f.path),
                        },
                        None => name.to_owned(),
                    },
                    f.kind,
                    n,
                )),
            ));
        }
        let count = file_rows.len();
        let commit_id = c.id.clone();
        let names: Rc<Vec<String>> = Rc::new(
            file_rows
                .iter()
                .map(|(lead, file)| match file {
                    None => lead.trim_end_matches('/').to_owned(),
                    Some((_, _, at)) => files[*at].path.rsplit('/').next().unwrap_or_default().to_owned(),
                })
                .collect(),
        );
        // The files each row stands for, a folder for all below it; deleted ones are gone.
        let paths: Rc<Vec<Vec<PathBuf>>> = Rc::new(
            file_rows
                .iter()
                .map(|(lead, file)| match file {
                    Some((_, _, at)) => std::slice::from_ref(&files[*at]).iter().collect::<Vec<_>>(),
                    None => {
                        let dir = lead.trim_end_matches('/');
                        files.iter().filter(|f| f.path.rsplit_once('/').is_some_and(|(d, _)| d == dir)).collect()
                    }
                })
                .map(|of| {
                    of.into_iter().filter(|f| f.kind != ChangeKind::Deleted).map(|f| base.join(&f.path)).collect()
                })
                .collect(),
        );
        let file_list = uniform_list(
            "git-details-files",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|n| {
                        let (lead, file) = &file_rows[n];
                        let row = div()
                            .id(("git-details-file", n))
                            .debug_selector(move || format!("git-details-file-{n}"))
                            .w_full()
                            .h(px(20.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .when(this.file_picked(&commit_id, n), |d| d.bg(p.selected))
                            .on_mouse_down(MouseButton::Right, {
                                let (id, paths) = (commit_id.clone(), paths.clone());
                                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                    if !this.file_picked(&id, n) {
                                        this.pick_file(&id, n, Modifiers::default(), window, cx);
                                    }
                                    let mut picked: Vec<PathBuf> = Vec::new();
                                    for (_, of) in paths.iter().enumerate().filter(|(i, _)| this.file_picked(&id, *i)) {
                                        of.iter().for_each(|p| {
                                            if !picked.contains(p) {
                                                picked.push(p.clone())
                                            }
                                        });
                                    }
                                    let backend = &this.git.read(cx).backend;
                                    if !ui::changes_menu(ui::LOG_CHANGES, &picked, backend, cx).is_empty() {
                                        this.menu = Some(Menu::Files(picked, e.position));
                                    }
                                    cx.notify();
                                })
                            });
                        match file {
                            None => {
                                let id = commit_id.clone();
                                row.text_color(p.fg_secondary)
                                    .child(lead.clone())
                                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                        this.pick_file(&id, n, e.modifiers(), window, cx)
                                    }))
                                    .into_any_element()
                            }
                            Some((name, kind, at)) => {
                                let (at, id, chain) = (*at, commit_id.clone(), chain.clone());
                                let color = match kind {
                                    ChangeKind::Added | ChangeKind::Untracked => p.vcs_added,
                                    ChangeKind::Deleted => p.vcs_deleted,
                                    ChangeKind::Conflicted => p.vcs_conflict,
                                    _ => p.vcs_modified,
                                };
                                row.cursor_pointer()
                                    .hover(|d| d.bg(p.hover))
                                    .pl(px(if lead.is_empty() { 0. } else { 14. }))
                                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                        this.pick_file(&id, n, e.modifiers(), window, cx);
                                        if e.click_count() == 2 {
                                            let (chain, from) = (chain.clone(), format!("{id}^"));
                                            this.workspace
                                                .update(cx, |w, cx| w.open_revs_diff(chain, at, from, id.clone(), cx))
                                                .ok();
                                        }
                                    }))
                                    .child(crate::icons::file_icon(name, px(14.), cx))
                                    .child(div().truncate().text_color(color).child(name.clone()))
                                    .into_any_element()
                            }
                        }
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0();
        let committed = (!c.committer.is_empty() && (c.committer != c.author || c.commit_time_ms != c.time_ms))
            .then(|| format!("Committed by {} {}", c.committer, date(c.commit_time_ms)));
        pane.flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(self.linked(
                "git-details-summary",
                c.summary.clone(),
                cx,
            )))
            .when(c.message.trim() != c.summary.trim(), |d| {
                d.child(
                    div()
                        .id("git-details-message")
                        .debug_selector(|| "git-details-message".to_string())
                        .max_h(px(160.))
                        .flex_none()
                        .overflow_y_scroll()
                        .whitespace_normal()
                        .child(self.linked("git-details-message-text", c.message.trim().to_owned(), cx)),
                )
            })
            .child(div().flex().flex_row().flex_wrap().gap(px(4.)).children(self.chips(&c.refs, &remotes, cx)))
            .child(
                div()
                    .text_color(p.fg_muted)
                    .text_size(metrics::fs_small())
                    .child(format!("{} <{}> {}", c.author, c.email, date(c.time_ms)))
                    .child(div().child(format!(
                        "{} {}",
                        c.short_id,
                        c.parents.iter().map(|p| p.chars().take(8).collect::<String>()).collect::<Vec<_>>().join(", ")
                    )))
                    .children(committed.map(|t| div().child(t))),
            )
            .child(div().mt_2().flex_none().text_color(p.fg_secondary).child(match files.len() {
                1 => crate::locale::text("1 file").to_string(),
                n => crate::locale::message("{count} files", "count", &n.to_string()),
            }))
            .child(
                div()
                    .flex_1()
                    .min_h(metrics::row() * 2.)
                    .flex()
                    .flex_col()
                    .key_context("GitLogFiles")
                    .track_focus(&self.files_focus)
                    .on_action({
                        let id = c.id.clone();
                        cx.listener(move |this, _: &CopyFiles, _, cx| this.copy_files(&id, &names, cx))
                    })
                    .child(file_list),
            )
            .child(self.containing(&c.id, cx))
    }

    fn open_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let me = cx.entity().downgrade();
        let close = {
            let me = me.clone();
            move |_: &mut Window, cx: &mut App| {
                me.update(cx, |t, cx| {
                    t.menu = None;
                    cx.notify();
                })
                .ok();
            }
        };
        match self.menu.as_ref()? {
            Menu::Filter(kind, at) => {
                let kind = *kind;
                let mut rows = vec![Row::item(0, "All")];
                let options = self.filter_options(kind, cx);
                let count = options.len();
                rows.extend(
                    options
                        .into_iter()
                        .enumerate()
                        .map(|(i, l)| if kind == FilterKind::Date { Row::item(i + 1, l) } else { Row::data(i + 1, l) }),
                );
                let select = Row::item(count + 1, "Select\u{2026}");
                if kind == FilterKind::Date {
                    rows.extend([Row::Sep, select]);
                } else {
                    rows.splice(1..1, [select, Row::Sep]);
                }
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| t.pick_filter(kind, id, window, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-filter-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Branch(branch, at) => {
                let rows = self.git.read(cx).branch_rows(branch, cx);
                let branch = branch.as_ref().clone();
                let pick = move |id| -> ctxpop::Pick {
                    let (me, branch) = (me.clone(), branch.clone());
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| {
                            t.menu = None;
                            t.git.update(cx, |g, cx| g.branch_action(branch.clone(), id, window, cx));
                            cx.notify();
                        })
                        .ok();
                    })
                };
                Some(ctxpop::menu("git-branch-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::PickedBranches(at) => {
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| t.run_picked_branches(id, window, cx)).ok();
                    })
                };
                let rows = self.picked_branch_rows(cx);
                Some(ctxpop::menu("git-branches-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::BranchesView(at) | Menu::Containing(at) => {
                let containing = matches!(self.menu, Some(Menu::Containing(_)));
                let rows = if containing {
                    vec![
                        Row::item(0, "Sort Alphabetically").active(!self.view.containing_by_date),
                        Row::item(1, "Sort by Last Commit").active(self.view.containing_by_date),
                    ]
                } else {
                    vec![
                        Row::item(2, "Group by Directory").active(self.view.group_by_directory),
                        Row::item(3, "Filter by Branch on Single Click").active(self.view.click_filters),
                    ]
                };
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, _, cx| {
                        me.update(cx, |t, cx| {
                            t.menu = None;
                            t.set_view(
                                |v| match id {
                                    0 | 1 => v.containing_by_date = id == 1,
                                    2 => v.group_by_directory = !v.group_by_directory,
                                    _ => v.click_filters = !v.click_filters,
                                },
                                cx,
                            )
                        })
                        .ok();
                    })
                };
                Some(ctxpop::menu("git-log-options", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Sort(at) => {
                let f = self.git.read(cx).filter.clone();
                let rows = vec![
                    Row::item(0, "By Commit Date").active(f.order == LogOrder::Date),
                    Row::item(1, "Topologically").active(f.order == LogOrder::Topo),
                    Row::item(2, "Incoming Commits First").active(f.order == LogOrder::Standard),
                    Row::Sep,
                    Row::item(3, "First Parent").active(f.first_parent),
                    Row::item(4, "No Merges").active(f.no_merges),
                ];
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, _, cx| {
                        me.update(cx, |t, cx| t.pick_sort(id, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-sort-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::View(at) => {
                let rows = vec![
                    Row::item(0, "Author").active(self.show_author),
                    Row::item(1, "Date").active(self.show_date),
                    Row::item(3, "Hash").active(self.show_hash),
                    Row::item(4, "Signature").active(self.show_signature),
                    Row::item(5, "GitHub Commit Checks").active(self.show_checks),
                    Row::item(6, "GitLab Pipelines").active(self.show_pipelines),
                    Row::Sep,
                    Row::item(2, "Not Cherry-Picked Commits").active(self.cherry_on),
                ];
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, _, cx| {
                        me.update(cx, |t, cx| t.pick_view(id, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-view-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Column(col, at) => {
                let col = *col;
                let shown = self.shown();
                let rows = vec![
                    Row::item(0, "Move Left").when(shown.first() != Some(&col)),
                    Row::item(1, "Move Right").when(shown.last() != Some(&col)),
                    Row::item(2, "Reset Width"),
                    Row::Sep,
                    Row::item(3, "Hide Column"),
                ];
                let pick = move |id| -> ctxpop::Pick {
                    let me = me.clone();
                    Box::new(move |_, _, cx| {
                        me.update(cx, |t, cx| t.pick_column(col, id, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-column-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Files(files, at) => {
                let entries = ui::changes_menu(ui::LOG_CHANGES, files, &self.git.read(cx).backend, cx);
                let rows = ui::rows(&entries, 0);
                let files = files.clone();
                let pick = move |id: usize| -> ctxpop::Pick {
                    let (me, run) = (me.clone(), entries[id].action(None, &files));
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| {
                            t.menu = None;
                            cx.notify();
                        })
                        .ok();
                        window.dispatch_action(run.boxed_clone(), cx);
                    })
                };
                Some(ctxpop::menu("git-files-menu", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Commit(commit, at) => {
                let rows = self.commit_rows(commit, cx);
                let commit = commit.clone();
                let pick = move |id| -> ctxpop::Pick {
                    let (me, commit) = (me.clone(), commit.clone());
                    Box::new(move |_, window, cx| {
                        me.update(cx, |t, cx| t.run_commit(commit.clone(), id, window, cx)).ok();
                    })
                };
                Some(ctxpop::menu("git-commit-menu", *at, &rows, pick, close, cx).into_any_element())
            }
        }
    }
}

impl LogPanel {
    /// The tabs of the Git window once a History was opened: the Log and one tab per History, each closable.
    fn history_tabs(&self, cx: &mut Context<Self>) -> Option<Div> {
        let git = self.git.read(cx);
        let (p, shown, worktrees) = (*theme::palette(cx), git.history_shown, git.worktrees_shown);
        let shown = if worktrees { Some(usize::MAX) } else { shown };
        let tab = |id: String, label: String, on: bool| {
            Button::new(SharedString::from(id.clone())).ghost().small().selected(on).label(label)
        };
        let mut strip = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(28.))
            .border_b_1()
            .border_color(p.border)
            .child(
                div().debug_selector(|| "git-tab-log".to_owned()).child(
                    tab("git-tab-log".into(), "Log".into(), shown.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.show_log_tab(cx)))),
                ),
            );
        for (i, h) in git.histories.iter().enumerate() {
            let id = format!("git-tab-history-{i}");
            strip = strip.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .debug_selector({
                                let id = id.clone();
                                move || id.clone()
                            })
                            .child(tab(id, h.label(), shown == Some(i)).on_click(cx.listener(
                                move |this, _, _, cx| this.git.update(cx, |g, cx| g.show_history_tab(i, cx)),
                            ))),
                    )
                    .child(
                        div().debug_selector(move || format!("git-tab-close-{i}")).child(
                            Button::new(SharedString::from(format!("git-tab-close-{i}")))
                                .ghost()
                                .small()
                                .label("\u{d7}")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.git.update(cx, |g, cx| g.close_history(i, cx))
                                })),
                        ),
                    ),
            );
        }
        strip = strip.child(
            div().debug_selector(|| "git-tab-worktrees".to_owned()).child(
                tab("git-tab-worktrees".into(), "Worktrees".into(), worktrees)
                    .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.show_worktrees(cx)))),
            ),
        );
        Some(strip)
    }

    /// The commits of a History tab: date, author and message; a click opens the diff of the commit.
    fn history_list(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let Some(tab) = self.git.read(cx).histories.get(i) else { return div().into_any_element() };
        let note = match (&tab.error, tab.loading, tab.rows.is_empty()) {
            (Some(e), ..) => Some(e.clone()),
            (None, true, _) => Some("Loading\u{2026}".to_owned()),
            (None, false, true) => Some("No commits".to_owned()),
            _ => None,
        };
        let rows: Vec<_> = tab
            .rows
            .iter()
            .enumerate()
            .map(|(k, r)| {
                div()
                    .id(("git-history-row", k))
                    .debug_selector(move || format!("git-history-row-{k}"))
                    .flex_none()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .text_size(metrics::fs_small())
                    .when(tab.selected == Some(k), |d| d.bg(p.selection))
                    .hover(|d| d.bg(p.toolbar_hover))
                    .child(div().flex_none().w(px(120.)).text_color(p.fg_muted).child(crate::difftab::stamp(r.time_ms)))
                    .child(div().flex_none().w(px(140.)).truncate().text_color(p.fg_muted).child(r.author.clone()))
                    .child(div().flex_1().min_w_0().truncate().child(r.summary.clone()))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.git.update(cx, |g, cx| g.select_history_row(i, k, cx))),
                    )
            })
            .collect();
        div()
            .id("git-history-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(note.map(|n| div().p_2().text_color(p.fg_muted).child(n)))
            .children(rows)
            .into_any_element()
    }
}

impl Render for LogPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.git.update(cx, |g, cx| {
            g.sync(cx);
            g.ensure_log(cx);
        });
        if !std::mem::replace(&mut self.users_asked, true) {
            self.git.update(cx, |g, cx| g.load_users(cx));
        }
        let (repo, busy) = {
            let g = self.git.read(cx);
            (g.repo, g.busy.is_some())
        };
        let root = div()
            .size_full()
            .flex()
            .flex_col()
            .key_context("GitLog")
            .on_action(cx.listener(|this, _: &FocusLogFilter, window, cx| this.focus_text(window, cx)));
        if repo == RepoState::NotRepo {
            let git = self.git.clone();
            return root
                .p_3()
                .gap_2()
                .child("This project is not a git repository.")
                .child(
                    div().child(
                        Button::new("git-init")
                            .primary()
                            .small()
                            .label("Initialize repository")
                            .disabled(busy)
                            .on_click(move |_, _, cx| git.update(cx, |g, cx| g.init_repository(cx))),
                    ),
                )
                .into_any_element();
        }
        let conflicts = super::ConflictsDialog::conflicted(self.git.read(cx)).len();
        let resolve = (conflicts > 0).then(|| {
            let workspace = self.workspace.clone();
            Button::new("git-resolve-conflicts")
                .primary()
                .small()
                .label(format!("Resolve Conflicts ({conflicts})"))
                .on_click(move |_, window, cx| {
                    workspace.update(cx, |w, cx| w.conflicts().update(cx, |d, cx| d.show(window, cx))).ok();
                })
        });
        let menu = self.open_menu(cx);
        let chooser = self.chooser(cx);
        root.children(resolve.map(|button| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .px_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(button)
        }))
        .children(self.history_tabs(cx))
        .child(match self.git.read(cx).history_shown {
            _ if self.git.read(cx).worktrees_shown => self.worktrees.clone().into_any_element(),
            Some(i) => self.history_list(i, cx).into_any_element(),
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(self.branches(cx))
                .child(div().flex_1().min_w(relative(0.25)).h_full().child(self.commit_list(cx)))
                .child(self.details(cx))
                .into_any_element(),
        })
        .children(menu)
        .children(chooser)
        .into_any_element()
    }
}

fn joined(names: Vec<String>) -> Option<String> {
    (!names.is_empty()).then(|| names.join(", "))
}

fn signature_label(code: &str) -> &'static str {
    match code {
        "G" => "Verified",
        "U" => "Good signature with unknown trust",
        "B" => "Bad signature",
        "X" => "Expired signature",
        "Y" => "Expired signing key",
        "R" => "Revoked signing key",
        _ => "Could not verify",
    }
}

#[cfg(test)]
mod tests {
    use super::{BRow, branch_rows};
    use ide_vcs::Branch;
    use std::collections::HashSet;

    fn branch(name: &str, remote: bool) -> Branch {
        Branch {
            name: name.into(),
            remote,
            current: false,
            upstream: None,
            tracked_tip: None,
            ahead: 0,
            behind: 0,
            outgoing: None,
            last_commit_ms: 0.,
            commit: String::new(),
        }
    }

    #[test]
    fn branches_group_into_folders_and_collapse() {
        let list = [
            branch("main", false),
            branch("feature/a", false),
            branch("feature/b", false),
            branch("origin/main", true),
        ];
        let rows = branch_rows(&list, &HashSet::new(), true);
        let names: Vec<String> = rows
            .iter()
            .map(|r| match r {
                BRow::Head => "HEAD".into(),
                BRow::Section { name, .. } => (*name).into(),
                BRow::Folder { name, depth, .. } => format!("{depth}:{name}/"),
                BRow::Branch { name, depth, .. } => format!("{depth}:{name}"),
            })
            .collect();
        assert_eq!(names, ["HEAD", "Local", "1:feature/", "2:a", "2:b", "1:main", "Remote", "1:origin/", "2:main"]);
        let closed = HashSet::from(["local/feature".to_owned()]);
        assert_eq!(branch_rows(&list, &closed, true).len(), rows.len() - 2);

        let flat = branch_rows(&list, &HashSet::new(), false);
        assert!(!flat.iter().any(|r| matches!(r, BRow::Folder { .. })));
        assert_eq!(flat.iter().filter(|r| matches!(r, BRow::Branch { depth: 1, .. })).count(), list.len());
    }
}
