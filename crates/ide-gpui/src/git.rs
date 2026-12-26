//! Git: the changes list, diff view, commit, branches, remote operations and the log.
//!
//! [`Git`] is the model shared by the Git tool window and the branch widget of the title bar
//! ([`GitBar`]); every backend call goes through it and ends with a refresh. Remote operations run
//! only from an explicit call and never force.

mod branchmenu;
pub(crate) mod checks;
pub(crate) mod commit;
mod commithunk;
pub mod commitmsg;
mod graph;
mod history;
mod javaimports;
mod log;
mod merge;
mod message;
mod mutate;
mod panel;
mod patch;
mod people;
mod rebaseplan;
mod remotes;
mod revtree;
mod rewrite;
mod share;
mod shelf;
mod stash;
mod submodules;
pub mod svn;
pub mod svnview;
mod sync;
mod track;
mod worktrees;

pub use branchmenu::rows as branch_menu_rows;
pub use checks::{Check, Sender as ChecksSender};
pub use commit::{
    CommitAndPush, CommitChanges, CommitPanel, CommitTab, CompleteMessage, ReformatMessage, ShowHistory, ToggleAmend,
    TreeRow, build as build_tree,
};
pub use commithunk::{ShownHunk, lines_of};
pub use graph::{GraphRow, RefKind, lane_color};
pub use history::{HistoryRow, HistoryTab};
pub use log::{CopyFiles, LogPanel};
pub use merge::{ConflictsDialog, How};
pub use panel::{ExtraAction, GitBar};
pub use patch::{ApplyPatchDialog, open_apply_patch};
pub use rebaseplan::{PlanRow, RebasePlanDialog, action_name, autosquash};
pub use remotes::{Editing as RemoteEditing, RemotesDialog, open_remotes, remote_problem};
pub use revtree::RevisionBrowser;
pub use share::{ShareDialog, ShareEvent, ShareForm, open_share};
pub use shelf::ShelfPanel;
pub use stash::StashPanel;
pub use submodules::RootBranch;
pub use sync::{Mode as SyncMode, SyncDialog};
pub use worktrees::{
    NewWorktreeDialog, WorktreesView, default_location as worktree_location, open_new_worktree, worktree_problem,
};

use crate::backend::{Backend, BackendEvent};
use crate::prompt::{Choice, Level, Prompt};
use crate::workspace::Workspace;
use futures::StreamExt as _;
use gpui_kit::component::diff::{DiffFile, DiffLinePosition, DiffMode, DiffSide, DiffState};
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeEvent, IdeResult, RequestId};
use ide_host::ops::vcs::commands::{self as vcs, RemoteOp};
use ide_host::ops::{self, Channel};
use ide_host::plugins::{CommitSelection, CommitSelectionRepo, PluginCommitCheckResult};
use ide_vcs::{
    Branch, BranchInfo, ChangeKind, ChangelistState, CheckoutOutcome, Commit, CommitOptions, FileStatus, LineHunk,
    LogQuery, PushSelection, PushTags, ShelvedChangeList, Stash,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

const PAGE: u32 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoState {
    Unknown,
    Repo,
    NotRepo,
}

pub enum GitEvent {
    Committed,
    /// These files of the last commit have no change left.
    CommittedClean(Vec<PathBuf>),
    /// Git's message for the commit that ends a merge ("Merge branch ...").
    MergeMessage(String),
    TextFilterCleared,
    /// A push finished; what the forges offer after one (Create Merge Request) hangs on it.
    Pushed(PushTarget),
    /// The remotes are not what they were (Manage Remotes, or `git remote` outside the IDE): which GitLab or
    /// GitHub project they name may have changed.
    RemotesChanged,
}

/// Where a push went: the remote (empty when the push named none) and the branch on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushTarget {
    pub remote: String,
    pub branch: String,
}

impl EventEmitter<GitEvent> for Git {}

/// Which part of a file's local change a diff shows: all of it (committed against the working tree), what is staged
/// (committed against the index) or what is not (index against the working tree).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Staging {
    All,
    Staged,
    Unstaged,
}

/// The earlier path of a staged rename (`renamed_from` is relative to the repository root).
pub fn renamed_from(c: &FileStatus) -> Option<PathBuf> {
    let root = c.path.0.ancestors().nth(Path::new(&c.rel_path).components().count())?;
    Some(root.join(c.renamed_from.as_ref()?))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Shown {
    File { path: PathBuf, staged: bool },
}

/// A hunk of the shown patch: where its stage button sits and the backend hunks it covers.
pub struct Hunk {
    pub marker: DiffLinePosition,
    indices: Vec<u32>,
}

pub struct DiffView {
    pub title: String,
    pub state: Entity<DiffState>,
    /// Repository root: diff paths are relative to it.
    pub base: PathBuf,
    /// The file whose hunks can be staged (an unstaged diff).
    stage_path: Option<PathBuf>,
    pub hunks: Vec<Hunk>,
}

pub struct Git {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    key: Option<PathBuf>,
    pub repo: RepoState,
    pub changes: Vec<FileStatus>,
    /// Counts the lists that were read from the repository: views that show file contents reload when it moves.
    pub revision: u64,
    pub lists: ChangelistState,
    /// Messages of earlier commits of this project, newest first.
    pub history: Vec<String>,
    pub info: Option<BranchInfo>,
    pub branches: Vec<Branch>,
    /// What was changed when the last commit ran, until the status after it is read.
    before_commit: Vec<PathBuf>,
    /// Counts the changes of `branches`, so a view can keep what it derived from them.
    pub branches_version: u64,
    pub diff: Option<DiffView>,
    shown: Option<Shown>,
    pub mode: DiffMode,
    pub log: Vec<Commit>,
    pub stashes: Vec<Stash>,
    pub shelves: Vec<ShelvedChangeList>,
    /// Why the shelf could not be read at the last refresh; the list then shows the shelves of the one before.
    pub shelf_error: Option<String>,
    pub log_more: bool,
    pub filter: LogFilter,
    /// The History tabs next to the Log, and the one shown (`None`: the Log).
    pub histories: Vec<HistoryTab>,
    pub history_shown: Option<usize>,
    /// The Worktrees tab of the Git window is shown.
    pub worktrees_shown: bool,
    pub worktrees: Vec<ide_vcs::Worktree>,
    pub worktrees_error: Option<String>,
    /// The Interactive Rebase dialog while it is open.
    pub rebase_plan: Option<WeakEntity<RebasePlanDialog>>,
    /// Branch comparison shown in the log: (the other branch, the current one).
    pub compare: Option<(String, String)>,
    /// What the last update brought in: the range `from..to` and the number of commits.
    pub update_info: Option<(String, usize)>,
    /// A merge was in progress at the last refresh, and its prepared message was asked for.
    merge_seen: bool,
    /// Favorite branches of this repository; `None` until the user edits them (then main and master are favorites).
    pub favorites: Option<Vec<String>>,
    /// Lane layout of `log`, computed off the UI thread; it trails `log` by the page being laid out.
    pub graph: Vec<GraphRow>,
    graph_state: graph::GraphState,
    pub(crate) graph_epoch: u64,
    graph_busy: bool,
    pub selected: Option<String>,
    /// The files the selected commit changed.
    pub commit_files: Vec<ide_vcs::ChangedFile>,
    /// The branches that contain the selected commit; `None` until they are read.
    pub containing: Option<Vec<String>>,
    pub users: Vec<String>,
    log_wanted: bool,
    log_gate: LogGate,
    pub busy: Option<String>,
    /// The commit being made, which [`Self::cancel_commit`] stops with its hooks.
    committing: Option<(RequestId, CancellationToken)>,
    /// Per `.gitignore`, the staged files it was last offered to unstage ([`crate::ignoredadd`]).
    pub(crate) ignored_offered: std::collections::HashMap<PathBuf, std::collections::HashSet<PathBuf>>,
    /// The last line git printed during a remote operation.
    pub progress: String,
    /// What the last failed or blocked operation said, in full.
    pub output: String,
    /// The refresh error shown in `output`, if it still is: the next good refresh takes it away.
    refresh_error: Option<String>,
    refreshing: bool,
    lists_edits: u64,
    /// The list (id, name) a stopped Cherry-pick or Revert created; it goes away once its changes are committed or
    /// reverted. Remembered for this session only: after a restart it stays until the user deletes it.
    auto_list: Option<(String, String)>,
    again: bool,
    /// The refresh that waits for files changed outside the editor to settle.
    files_changed: Option<Task<()>>,
    /// The tag the last Delete Tag removed, until it is restored.
    pub last_deleted_tag: Option<ide_vcs::DeletedTag>,
    /// The configured remotes at the last refresh.
    pub remotes: Vec<ide_vcs::Remote>,
    /// The repositories of the project, the primary first (submodules and nested repositories after it).
    pub roots: Vec<vcs::VcsRoot>,
    /// The branch beside each repository root of the Project view.
    pub root_branches: std::collections::HashMap<PathBuf, RootBranch>,
    root_branches_run: u64,
    _events: Subscription,
    /// Created or deleted files waiting for their question or staging.
    pending: Vec<track::Request>,
    wakers: Vec<Subscription>,
}

/// Debounce of the web version's `fsChanged` handler.
const FILES_CHANGED_AFTER: Duration = Duration::from_millis(250);

impl Git {
    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::VcsChanged { .. }) | BackendEvent::Saved { result: Ok(()), .. } => {
                this.refresh(cx)
            }
            BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => this.load_root_branches(cx),
            // A status run rewrites `.git/index`, so a batch with nothing outside `.git` is left alone.
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, ignore_rules })
                if !ignore_rules.is_empty()
                    || created
                        .iter()
                        .chain(modified)
                        .chain(removed)
                        .any(|p| !p.components().any(|c| c.as_os_str() == ".git")) =>
            {
                this.files_changed = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(FILES_CHANGED_AFTER).await;
                    this.update(cx, |this, cx| this.refresh(cx)).ok();
                }))
            }
            _ => {}
        });
        Self {
            files_changed: None,
            auto_list: None,
            workspace,
            backend,
            key: None,
            repo: RepoState::Unknown,
            changes: Vec::new(),
            revision: 0,
            lists: ChangelistState::initial(),
            history: Vec::new(),
            info: None,
            branches: Vec::new(),
            before_commit: Vec::new(),
            branches_version: 0,
            diff: None,
            shown: None,
            mode: DiffMode::Split,
            log: Vec::new(),
            stashes: Vec::new(),
            shelves: Vec::new(),
            shelf_error: None,
            log_more: false,
            filter: LogFilter::default(),
            histories: Vec::new(),
            history_shown: None,
            worktrees_shown: false,
            worktrees: Vec::new(),
            worktrees_error: None,
            rebase_plan: None,
            compare: None,
            update_info: None,
            merge_seen: false,
            favorites: None,
            graph: Vec::new(),
            graph_state: graph::GraphState::default(),
            graph_epoch: 0,
            graph_busy: false,
            selected: None,
            commit_files: Vec::new(),
            containing: None,
            users: Vec::new(),
            log_wanted: false,
            log_gate: LogGate::default(),
            busy: None,
            committing: None,
            ignored_offered: Default::default(),
            progress: String::new(),
            output: String::new(),
            refresh_error: None,
            refreshing: false,
            lists_edits: 0,
            again: false,
            last_deleted_tag: None,
            remotes: Vec::new(),
            roots: Vec::new(),
            root_branches: Default::default(),
            root_branches_run: 0,
            _events: events,
            pending: Vec::new(),
            wakers: Vec::new(),
        }
    }

    /// Follows the open project; called from render like the run configurations do.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let key = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        if key == self.key {
            return;
        }
        self.key = key;
        self.auto_list = None;
        self.repo = RepoState::Unknown;
        self.changes.clear();
        self.lists = ChangelistState::initial();
        self.history = key_history(&self.backend, self.key.as_deref());
        self.favorites = self.key.as_deref().and_then(|r| load_json(&keyed_file(&self.backend, r, "branch-favorites")));
        self.compare = None;
        self.update_info = None;
        (self.worktrees, self.worktrees_error, self.worktrees_shown) = (Vec::new(), None, false);
        self.filter.range = None;
        self.filter.set_authors(Vec::new());
        self.filter.set_branches(Vec::new());
        self.filter.set_paths(Vec::new());
        self.info = None;
        self.branches.clear();
        self.roots.clear();
        self.users.clear();
        self.root_branches.clear();
        self.root_branches_run += 1;
        self.branches_version += 1;
        self.diff = None;
        self.shown = None;
        self.log.clear();
        self.output.clear();
        self.refresh(cx);
    }

    pub fn root(&self) -> Option<&Path> {
        self.key.as_deref()
    }

    pub fn branch_name(&self) -> Option<&str> {
        self.info.as_ref().and_then(|i| i.head.as_deref())
    }

    pub fn staged(&self) -> Vec<&FileStatus> {
        self.changes.iter().filter(|c| c.staged.is_some()).collect()
    }

    pub fn unstaged(&self) -> Vec<&FileStatus> {
        self.changes.iter().filter(|c| c.unstaged.is_some_and(|k| k != ChangeKind::Untracked)).collect()
    }

    pub fn untracked(&self) -> Vec<&FileStatus> {
        self.changes.iter().filter(|c| c.unstaged == Some(ChangeKind::Untracked)).collect()
    }

    /// Why Commit is disabled, if it is.
    pub fn commit_block(&self, message: &str, amend: bool) -> Option<&'static str> {
        if self.busy.is_some() {
            Some("Another operation is running")
        } else if message.trim().is_empty() {
            Some("Enter a commit message")
        } else if !amend && self.staged().is_empty() {
            Some("Nothing is staged")
        } else {
            None
        }
    }

    /// Why Commit is disabled when `selected` files are ticked in the Commit window.
    pub fn commit_block_for(&self, message: &str, amend: bool, selected: usize) -> Option<&'static str> {
        if self.busy.is_some() {
            Some("Another operation is running")
        } else if message.trim().is_empty() {
            Some("Enter a commit message")
        } else if !amend && selected == 0 && !self.merging() {
            Some("Nothing is selected")
        } else {
            None
        }
    }

    /// A merge waits for its commit (git's MERGE_HEAD exists).
    pub fn merging(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.operation.as_deref() == Some("merge"))
    }

    /// Refresh pressed by the user: also drops the linked worktrees Git removed meanwhile.
    pub fn refresh_roots(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { vcs::vcs_refresh_roots(&host, &w).await });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                tracing::debug!("cannot refresh the repositories: {e}");
            }
            this.update(cx, |this, cx| this.refresh(cx)).ok();
        })
        .detach();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.key.is_none() {
            return;
        }
        if self.refreshing {
            self.again = true;
            return;
        }
        self.refreshing = true;
        let edits = self.lists_edits;
        let auto = self.auto_list.clone();
        let task = self.backend.call(cx, |host, w| async move {
            let status = ops::vcs::vcs_status(&host, &w).await?;
            let info = vcs::vcs_branch_info(&host, &w, None).await?;
            let branches = vcs::vcs_branches(&host, &w, None).await?;
            let lists = vcs::vcs_changelists_load(&host, &w).await.unwrap_or_else(|_| ChangelistState::initial());
            let stashes = vcs::vcs_stashes(&host, &w, None).await.unwrap_or_default();
            let shelves = vcs::vcs_shelves(&host, &w).await;
            Ok((status, info, branches, lists, stashes, shelves))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.refreshing = false;
                match result {
                    Ok((changes, info, branches, lists, stashes, shelves)) => {
                        this.repo = RepoState::Repo;
                        if this.refresh_error.take().is_some_and(|e| e == this.output) {
                            this.output.clear();
                        }
                        this.refresh_remotes(cx);
                        this.load_roots(cx);
                        this.revision += 1;
                        (this.changes, this.info, this.branches) = (changes, Some(info), branches);
                        if !this.again {
                            let mut clean = std::mem::take(&mut this.before_commit);
                            clean.retain(|p| !this.changes.iter().any(|c| c.path.0 == *p));
                            if !clean.is_empty() {
                                cx.emit(GitEvent::CommittedClean(clean));
                            }
                        }
                        this.stashes = stashes;
                        match shelves {
                            Ok(shelves) => (this.shelves, this.shelf_error) = (shelves, None),
                            Err(e) => this.shelf_error = Some(e.message),
                        }
                        this.branches_version += 1;
                        if edits == this.lists_edits {
                            this.lists = lists;
                        }
                        if let Some(auto) = auto {
                            this.drop_auto_list(&auto, cx);
                        }
                        this.reload_diff(cx);
                        this.sync_merge(cx);
                        if this.log_wanted {
                            this.reload_log(cx);
                        }
                    }
                    Err(e) if e.kind == ErrorKind::Unavailable && e.message.contains("not a git repository") => {
                        this.repo = RepoState::NotRepo;
                        (this.changes, this.info, this.branches) = (Vec::new(), None, Vec::new());
                        this.stashes.clear();
                        this.shelves.clear();
                        this.remotes.clear();
                        this.branches_version += 1;
                        (this.diff, this.shown) = (None, None);
                    }
                    Err(e) => {
                        this.refresh_error = Some(e.message.clone());
                        this.output = e.message;
                    }
                }
                if std::mem::take(&mut this.again) {
                    this.refresh(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs `task` as the one busy operation; its error is kept in full, the list is refreshed after.
    fn exec<T: 'static>(
        &mut self,
        label: &str,
        task: Task<IdeResult<T>>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        self.busy = Some(label.to_owned());
        self.output.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                this.committing = None;
                match result {
                    Ok(value) => then(this, value, cx),
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                    Err(e) => this.fail(e.message, cx),
                }
                this.refresh(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Keeps what a failed or blocked operation said in full and raises its first line as a notice.
    fn fail(&mut self, text: String, cx: &mut Context<Self>) {
        let line = text.lines().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_owned());
        self.output = text;
        if let (Some(line), Ok(overlay)) = (line, self.workspace.read_with(cx, |w, _| w.overlay().clone())) {
            overlay.update(cx, |o, cx| o.notify(Level::Warning, line, cx));
        }
    }

    /// Saves every unsaved tab first, as the desktop does: git sees the files, not the buffers. When a
    /// save fails nothing runs and the editor says why.
    pub(crate) fn after_saving(
        &mut self,
        run: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let editors = self.workspace.read_with(cx, |w, _| w.editors().clone()).ok();
        let Some(editors) = editors.filter(|e| !e.read(cx).to_save(cx).is_empty()) else {
            return run(self, cx);
        };
        let git = cx.entity();
        editors.update(cx, |a, cx| a.save_all_then(move |_, cx| git.update(cx, |g, cx| run(g, cx)), cx));
    }

    pub fn init_repository(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.key.clone() else { return };
        let task = self.backend.call(cx, move |host, w| async move { vcs::vcs_init(&host, &w, root).await });
        self.exec("Initializing\u{2026}", task, cx, |_, (), _| {});
    }

    pub fn stage(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.after_saving(|this, cx| this.do_stage(paths, cx), cx);
    }

    fn do_stage(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move { vcs::vcs_stage(&host, &w, paths).await });
        self.exec("Staging\u{2026}", task, cx, |_, (), _| {});
    }

    pub fn unstage(&mut self, mut paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // Unstaging only the new name of a staged rename would leave the old name staged as deleted.
        let renamed = self.changes.iter().filter(|c| c.staged.is_some() && paths.contains(&c.path.0));
        let old: Vec<PathBuf> = renamed.filter_map(renamed_from).filter(|old| !paths.contains(old)).collect();
        paths.extend(old);
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { vcs::vcs_unstage(&host, &w, paths).await });
        self.exec("Unstaging\u{2026}", task, cx, |_, (), _| {});
    }

    /// Takes the staged additions among `paths` that `ignore_file` covers out of the index; the files stay.
    pub(crate) fn unstage_ignored(&mut self, ignore_file: PathBuf, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_unstage_ignored_additions(&host, &w, ignore_file, paths).await
        });
        self.exec("Unstaging\u{2026}", task, cx, |_, (), _| {});
    }

    /// Asks before throwing away the working tree changes of `path`; Cancel changes nothing.
    pub fn confirm_revert(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_rollback(vec![path], window, cx);
    }

    /// Asks before throwing away the working tree changes under `paths` (folders included); only
    /// paths that have a change are rolled back, so an ignored or clean file is never touched.
    /// A moved submodule pointer is matched exactly: the files inside the submodule are left alone.
    /// Cancel changes nothing.
    pub fn confirm_rollback(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let canon: Vec<PathBuf> = paths.iter().map(|p| p.canonicalize().unwrap_or_else(|_| p.clone())).collect();
        let selected: Vec<PathBuf> = paths.iter().chain(&canon).cloned().collect();
        let hit = rollback_hits(&self.changes, &selected, |p| self.is_submodule(p));
        if hit.is_empty() {
            return;
        }
        let untracked = hit.iter().any(|c| c.unstaged == Some(ChangeKind::Untracked));
        let name = if let [one] = hit.as_slice() {
            one.rel_path.clone()
        } else {
            crate::locale::message("{n} files", "n", &hit.len().to_string())
        };
        let paths: Vec<PathBuf> = hit.iter().map(|c| c.path.0.clone()).collect();
        let body = if untracked {
            crate::locale::message(
                "{name}: untracked files are deleted by a rollback; this cannot be undone.",
                "name",
                &name,
            )
        } else if paths.iter().all(|p| self.is_submodule(p)) {
            crate::locale::message(
                "{name} goes back to the commit the project records; the files inside it are kept.",
                "name",
                &name,
            )
        } else {
            crate::locale::message(
                "All uncommitted changes to {name} in the working tree are lost; this cannot be undone.",
                "name",
                &name,
            )
        };
        let git = cx.entity();
        let prompt = Prompt {
            title: crate::locale::message("Roll back {name}?", "name", &name),
            body,
            input: None,
            choices: vec![
                Choice::new("Revert", move |_, _, cx| git.update(cx, |g, cx| g.revert(paths, cx))).danger(),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn revert(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let (pointers, others): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| self.is_submodule(p));
        if !pointers.is_empty() {
            return self.rollback_pointers(pointers, others, cx);
        }
        let paths = others;
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { vcs::vcs_discard(&host, &w, paths).await });
        self.exec("Reverting\u{2026}", task, cx, |_, (), _| {});
    }

    /// Get from Revision: writes and removes the files of `takes`, then says what went wrong, if anything did.
    pub fn get_from_revision(
        &mut self,
        takes: Vec<crate::branchcompare::Take>,
        then: impl FnOnce(Option<String>, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.after_saving(
            |this, cx| {
                let task = this.backend.call_trusted(cx, move |host, w| async move {
                    for t in takes {
                        vcs::vcs_get_from_revision(&host, &w, t.revision, t.restored, t.removed).await?;
                    }
                    Ok(())
                });
                let task = cx.spawn(async move |_, cx| {
                    let result = task.await;
                    let error = result.as_ref().err().map(|e| e.message.clone());
                    cx.update(|cx| then(error, cx));
                    result
                });
                this.exec("Getting files from the revision\u{2026}", task, cx, |_, (), _| {});
            },
            cx,
        );
    }

    pub fn commit(&mut self, message: String, amend: bool, cx: &mut Context<Self>) {
        self.commit_with(CommitRequest { message, amend, ..Default::default() }, cx);
    }

    /// Commits what the request names: with `include` only the ticked files (unstaged ones are taken
    /// with their working tree content, staged ones that are not ticked stay staged), else the index.
    pub fn commit_with(&mut self, request: CommitRequest, cx: &mut Context<Self>) {
        let selected = request.include.as_ref().map_or_else(|| self.staged().len(), Vec::len);
        if self.commit_block_for(&request.message, request.amend, selected).is_some() {
            return;
        }
        self.after_saving(move |this, cx| this.do_commit(request, cx), cx);
    }

    /// A staging-area commit has no inclusion list. Its checks must inspect the index too, including
    /// for a file whose working copy has changed since it was staged.
    fn commit_paths_for_checks(&self, request: &CommitRequest) -> Option<Vec<PathBuf>> {
        request
            .include
            .clone()
            .or_else(|| (!self.merging()).then(|| self.staged().into_iter().map(|c| c.path.0.clone()).collect()))
    }

    /// Commits like [`Self::commit_with`]; when Settings › Version Control › Git warns about large
    /// files and ticked files are over the limit, asks first.
    pub fn commit_checked(&mut self, request: CommitRequest, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.backend.effective();
        let staged = request.include.is_none();
        let include =
            self.commit_paths_for_checks(&request).filter(|i| settings.vcs.commit.check_todo && !i.is_empty());
        let Some(include) = include else { return self.commit_large_checked(request, window, cx) };
        if self.commit_block_for(&request.message, request.amend, include.len()).is_some() {
            return;
        }
        let patterns = crate::todo::Pattern::all(&settings.todo);
        let base = if request.amend { "HEAD~1" } else { "HEAD" };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut found = Vec::new();
            for path in include {
                let after = if staged {
                    let Ok(Some(text)) = vcs::vcs_staged_text(&host, &w, path.clone()).await else { continue };
                    text.text
                } else {
                    let Ok(text) = crate::backend::read_text(&host, &path) else { continue };
                    text
                };
                let before = vcs::vcs_file_at(&host, &w, path.clone(), Some(base.into())).await.ok().flatten();
                let items = crate::todo::new_items(before.as_deref(), &after, &patterns);
                found.extend(items.into_iter().map(|(line, text)| (path.clone(), line, text)));
            }
            Ok(found)
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await.unwrap_or_default();
            this.update_in(cx, |this, window, cx| {
                if found.is_empty() {
                    this.commit_large_checked(request, window, cx);
                } else {
                    this.ask_todos(found, request, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Commit Checks › Check TODO: the commit adds TODO items; commit anyway or go back to them.
    fn ask_todos(
        &mut self,
        found: Vec<(PathBuf, u32, String)>,
        request: CommitRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut items: Vec<String> = found
            .iter()
            .take(5)
            .map(|(path, line, text)| {
                let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into());
                format!("{name}:{}: {}", line + 1, text.trim())
            })
            .collect();
        if found.len() > 5 {
            items.push(crate::locale::message("and {count} more", "count", &(found.len() - 5).to_string()));
        }
        let git = cx.entity();
        let prompt = Prompt {
            title: if found.len() == 1 {
                crate::locale::text("1 TODO item found").to_string()
            } else {
                crate::locale::message("{count} TODO items found", "count", &found.len().to_string())
            },
            body: crate::locale::message("The changes add:\n{items}", "items", &items.join("\n")),
            input: None,
            choices: vec![
                Choice::new("Commit Anyway", move |_, window, cx| {
                    git.update(cx, |g, cx| g.commit_large_checked(request, window, cx))
                }),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn commit_large_checked(&mut self, request: CommitRequest, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.backend.effective().vcs.git;
        let staged = request.include.is_none();
        let include = self
            .commit_paths_for_checks(&request)
            .filter(|i| !i.is_empty() && settings.warn_large_files && settings.large_file_mb > 0);
        let Some(include) = include else { return self.commit_plugin_checked(request, window, cx) };
        if self.commit_block_for(&request.message, request.amend, include.len()).is_some() {
            return;
        }
        let limit_mb = settings.large_file_mb;
        let roots = self.root_paths();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            large_files(&host, &w, &roots, include, staged, u64::from(limit_mb) * 1024 * 1024).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let large = task.await.unwrap_or_default();
            this.update_in(cx, |this, window, cx| {
                if large.is_empty() {
                    this.commit_plugin_checked(request, window, cx);
                } else {
                    this.ask_large_files(large, limit_mb, request, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn ask_large_files(
        &mut self,
        large: Vec<ide_vcs::LargeCommitFile>,
        limit_mb: u32,
        request: CommitRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mb = |size: u64| size as f64 / (1024.0 * 1024.0);
        let mut names: Vec<String> = large
            .iter()
            .take(5)
            .map(|f| {
                let name =
                    f.path.0.file_name().map_or_else(|| f.path.0.display().to_string(), |n| n.to_string_lossy().into());
                format!("{name} ({:.1} MB)", mb(f.size))
            })
            .collect();
        if large.len() > 5 {
            names.push(crate::locale::message("and {count} more", "count", &(large.len() - 5).to_string()));
        }
        let git = cx.entity();
        let prompt = Prompt {
            title: if large.len() == 1 {
                crate::locale::text("Commit a large file?").to_string()
            } else {
                crate::locale::message("Commit {count} large files?", "count", &large.len().to_string())
            },
            body: crate::locale::messages(
                "Larger than {limit} MB: {files}.",
                &[("limit", &limit_mb.to_string()), ("files", &names.join(", "))],
            ),
            input: None,
            choices: vec![
                Choice::new("Commit Anyway", move |_, window, cx| {
                    git.update(cx, |g, cx| g.commit_plugin_checked(request, window, cx))
                }),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    /// What committing `request` would commit, per repository, for the plugins that work on it.
    pub(crate) fn commit_selection(
        &self,
        request: CommitRequest,
        revision: u64,
        cx: &App,
    ) -> Task<IdeResult<CommitSelection>> {
        let (roots, merging) = (self.root_paths(), self.merging());
        self.backend.call_trusted(cx, move |host, w| async move {
            let options = request.options();
            let planned = commit_plan(&host, &w, &roots, request.include, options, merging).await;
            let planned = match planned {
                Err(e) if e.kind == ErrorKind::Unavailable && e.message == NOTHING_SELECTED => Vec::new(),
                planned => planned?,
            };
            let repositories = planned.into_iter().filter_map(|(root, options)| {
                let root = root.or_else(|| roots.first().cloned())?;
                Some(CommitSelectionRepo { root: ide_core::IpcPath(root), options })
            });
            let repositories = repositories.collect();
            Ok(CommitSelection { revision, message: request.message, amend: request.amend, repositories })
        })
    }

    /// Commits like [`Self::commit_with`] once the before-commit checks of the plugins have found nothing.
    fn commit_plugin_checked(&mut self, request: CommitRequest, window: &mut Window, cx: &mut Context<Self>) {
        let checks = crate::plugins::commit::enabled_checks(&self.backend, cx);
        let selected = request.include.as_ref().map_or_else(|| self.staged().len(), Vec::len);
        if checks.is_empty() || self.commit_block_for(&request.message, request.amend, selected).is_some() {
            return self.commit_with(request, cx);
        }
        let window = window.window_handle();
        self.after_saving(
            move |this, cx| {
                let selection = this.commit_selection(request.clone(), 0, cx);
                let backend = this.backend.clone();
                let id = RequestId::next();
                let task = cx.spawn(async move |_, cx| {
                    let selection = selection.await?;
                    cx.update(|cx| crate::plugins::commit::check(&backend, selection, checks, id, cx)).await
                });
                this.exec("Checking the commit\u{2026}", task, cx, move |_, results, cx| {
                    let git = cx.entity();
                    cx.defer(move |cx| {
                        let shown = window.update(cx, |_, window, cx| {
                            git.update(cx, |g, cx| g.after_plugin_checks(results, request, window, cx))
                        });
                        shown.ok();
                    });
                });
                this.committing = Some((id, CancellationToken::new()));
            },
            cx,
        );
    }

    fn after_plugin_checks(
        &mut self,
        results: Vec<PluginCommitCheckResult>,
        request: CommitRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut found, first) = crate::plugins::commit::problems(&results);
        if found.is_empty() {
            return self.commit_with(request, cx);
        }
        let count = found.len();
        if count > 5 {
            found.truncate(5);
            found.push(crate::locale::message("and {count} more", "count", &(count - 5).to_string()));
        }
        let git = cx.entity();
        let mut choices = vec![Choice::new("Commit Anyway", move |_, _, cx| {
            git.update(cx, |g, cx| g.commit_with(request, cx));
        })];
        if let Some((path, at)) = first {
            let workspace = self.workspace.clone();
            choices.push(Choice::new("Show Problem", move |_, window, cx| {
                workspace.update(cx, |w, cx| w.open_file(path, Some(at), window, cx)).ok();
            }));
        }
        choices.push(Choice::cancel());
        let title = match count {
            1 => crate::locale::text("A commit check found a problem").to_string(),
            n => crate::locale::message("Commit checks found {count} problems", "count", &n.to_string()),
        };
        let prompt = Prompt { title, body: found.join("\n"), input: None, choices };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn do_commit(&mut self, request: CommitRequest, cx: &mut Context<Self>) {
        let options = request.options();
        let (message, push) = (request.message.clone(), request.push);
        let include = request.include.clone();
        let roots = self.root_paths();
        let merging = self.merging();
        let id = RequestId::next();
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let planned = commit_plan(&host, &w, &roots, include, options, merging).await?;
            commit_planned(&host, &w, planned, request.message, id, &stop).await
        });
        let amend = request.amend;
        self.exec("Committing\u{2026}", task, cx, move |this, commits, cx| {
            if !commits.made.is_empty() {
                this.log_wanted.then(|| this.reload_log(cx));
            }
            if let Some(stopped) = commits.stopped {
                return this.fail(this.stopped_commit_text(amend, &commits.made, &stopped), cx);
            }
            this.remember(message);
            this.before_commit = this.changes.iter().map(|c| c.path.0.clone()).collect();
            cx.emit(GitEvent::Committed);
            if push {
                this.push_committed(commits.made, cx);
            }
        });
        self.committing = Some((id, stopped));
    }

    /// Repositories are committed one after another: the ones before a failure keep their commit, so a failure or a
    /// cancellation says which are done, which one stopped and which were not started.
    fn stopped_commit_text(&self, amend: bool, made: &[Option<PathBuf>], stopped: &StoppedCommit) -> String {
        let cancelled = stopped.error.kind == ErrorKind::Cancelled;
        let title = match (cancelled, made.is_empty(), amend) {
            (true, _, false) => "Commit cancelled",
            (true, _, true) => "Amend commit cancelled",
            (false, true, false) => "Commit failed",
            (false, true, true) => "Amend commit failed",
            (false, false, false) => "Commit partially failed",
            (false, false, true) => "Amend commit partially failed",
        };
        let made: Vec<PathBuf> = made.iter().flatten().cloned().collect();
        let mut lines = vec![crate::locale::text(title).to_string()];
        for (text, roots) in [
            ("Stopped in {repositories}.", stopped.at.as_slice()),
            ("Completed in {repositories}.", &made),
            ("Not started in {repositories}.", &stopped.rest),
        ] {
            if !roots.is_empty() {
                lines.push(crate::locale::message(text, "repositories", &self.repository_names(roots)));
            }
        }
        if !cancelled {
            lines.push(format!("\n{}", stopped.error.message));
        }
        lines.join("\n")
    }

    /// Whether a commit is being made, which [`Self::cancel_commit`] can stop.
    pub fn committing(&self) -> bool {
        self.committing.is_some()
    }

    /// Stops the commit being made, a hook that never returns included; nothing is committed.
    pub fn cancel_commit(&mut self, cx: &mut Context<Self>) {
        if let Some((id, stop)) = self.committing.take() {
            stop.cancel();
            self.backend.host.cancel_request(id);
            cx.notify();
        }
    }

    /// Commit and Push: pushes every repository a commit went to, submodules before their parents, so the
    /// parent's new pointer never reaches the remote ahead of the submodule commit it names.
    fn push_committed(&mut self, committed: Vec<Option<PathBuf>>, cx: &mut Context<Self>) {
        let primary = self.root_paths().first().cloned();
        if committed.iter().all(|r| r.is_none() || *r == primary) {
            return self.push(cx);
        }
        if self.busy.is_some() {
            return;
        }
        let upstream = self.info.as_ref().and_then(|i| i.upstream.clone());
        let pushed = match upstream.as_deref().and_then(|u| u.split_once('/')) {
            Some((remote, branch)) => PushTarget { remote: remote.to_owned(), branch: branch.to_owned() },
            None => PushTarget { remote: String::new(), branch: self.branch_name().unwrap_or_default().to_owned() },
        };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            for root in &committed {
                let info = vcs::vcs_branch_info(&host, &w, root.clone()).await?;
                let set_upstream = info.upstream.is_none();
                let op = RemoteOp::Push {
                    force_with_lease: false,
                    set_upstream,
                    tags: None,
                    force: false,
                    no_verify: false,
                };
                let out = Channel::new(|_: String| {});
                vcs::vcs_remote(&host, &w, root.clone(), RequestId::next(), op, out, None).await?;
            }
            Ok(committed.len())
        });
        self.exec("Pushing\u{2026}", task, cx, |this, n, cx| {
            this.done(format!("Pushed {n} {}", if n == 1 { "repository" } else { "repositories" }), cx);
            cx.emit(GitEvent::Pushed(pushed));
        });
    }

    fn remember(&mut self, message: String) {
        let message = message.trim().to_owned();
        self.history.retain(|m| *m != message);
        self.history.insert(0, message);
        self.history.truncate(50);
        save_history(&self.backend, self.key.as_deref(), &self.history);
    }

    /// Changes the change lists; files not yet assigned are pinned to the active list first so a
    /// new active list does not take them over.
    pub fn edit_lists(&mut self, edit: impl FnOnce(&mut ChangelistState), cx: &mut Context<Self>) {
        let rels: Vec<String> = self.changes.iter().map(|c| c.rel_path.clone()).collect();
        for rel in rels {
            let id = list_of(&self.lists, &rel).to_owned();
            self.lists.files.insert(rel, id);
        }
        edit(&mut self.lists);
        self.lists_edits += 1;
        // Written before returning so saves land in order, and never into another project than the one shown.
        let saved = (|| {
            let (host, window) = (&self.backend.host, &self.backend.window);
            host.require_trust(window)?;
            if self.key.as_deref() != Some(host.project_root(window)?.as_path()) {
                return Err(ide_core::IdeError::new(
                    ErrorKind::Unavailable,
                    "The project changed: the changelists were not saved",
                ));
            }
            vcs::vcs_changelists_save(host, window, self.lists.clone())
        })();
        if let Err(e) = saved {
            self.fail(e.message, cx);
        }
        cx.notify();
    }

    /// Puts `paths` into the list `name`, adding it unless it exists; only a list added here is remembered for removal.
    fn list_paths(&mut self, name: &str, paths: &[String], cx: &mut Context<Self>) {
        let mut created = None;
        self.edit_lists(
            |state| {
                let id = match state.lists.iter().find(|l| l.name == name) {
                    Some(list) => list.id.clone(),
                    None => {
                        let id = add_list(state, name);
                        created = Some(id.clone());
                        id
                    }
                };
                move_files(state, paths, &id);
            },
            cx,
        );
        if let Some(id) = created {
            self.auto_list = Some((id, name.to_owned()));
        }
    }

    /// Removes the automatic list once no Cherry-pick or Revert is in progress and none of its files is changed;
    /// a list the user made active, renamed or filled with files that are still changed stays.
    fn drop_auto_list(&mut self, auto: &(String, String), cx: &mut Context<Self>) {
        if self.auto_list.as_ref() != Some(auto) || stopped_operation(self.info.as_ref()) {
            return;
        }
        let (id, name) = auto;
        let kept =
            self.lists.lists.iter().find(|l| &l.id == id).is_some_and(|l| &l.name == name) && self.lists.active != *id;
        if kept && self.changes.iter().any(|c| list_of(&self.lists, &c.rel_path) == id) {
            return;
        }
        self.auto_list = None;
        if kept {
            self.edit_lists(|state| _ = remove_list(state, id), cx);
        }
    }

    /// Keep unsaved buffers in memory for a context switch. Other Git operations retain
    /// their normal save-before-run behavior. Checkout errors leave the view untouched.
    fn before_checkout(&mut self, run: impl FnOnce(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        if self.backend.effective().vcs.restore_branch_context {
            run(self, cx);
        } else {
            self.after_saving(run, cx);
        }
    }

    pub fn checkout(&mut self, branch: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.before_checkout(move |this, cx| this.do_checkout(branch, cx), cx);
    }

    fn do_checkout(&mut self, branch: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_checkout(&host, &w, None, branch, false, None, None).await
        });
        self.exec("Checking out\u{2026}", task, cx, |this, outcome, cx| {
            let text = blocked(&outcome);
            if text.is_empty() {
                this.output.clear();
            } else {
                this.fail(text, cx);
            }
        });
    }

    pub fn create_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let name = name.trim().to_owned();
        if self.busy.is_some() || name.is_empty() {
            return;
        }
        self.before_checkout(move |this, cx| this.do_create_branch(name, cx), cx);
    }

    fn do_create_branch(&mut self, name: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_create_branch(&host, &w, None, name, None, true, None, None, None, None).await
        });
        self.exec("Creating the branch\u{2026}", task, cx, |this, made, cx| {
            let text = blocked(&made.checkout);
            if text.is_empty() {
                this.output.clear();
            } else {
                this.fail(text, cx);
            }
        });
    }

    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        self.remote(
            "Fetching\u{2026}",
            RemoteOp::Fetch { background: false, report: false, skip_remotes: Vec::new() },
            "Fetched from the remotes".into(),
            cx,
        );
    }

    pub fn pull(&mut self, cx: &mut Context<Self>) {
        self.pull_with(false, cx);
    }

    /// Update Project: pull by merge or by rebase.
    pub fn pull_with(&mut self, rebase: bool, cx: &mut Context<Self>) {
        self.after_saving(
            move |this, cx| {
                let op = RemoteOp::Pull { rebase, expected_branch: None };
                this.remote_tracked("Updating\u{2026}", op, true, cx, move |this, received, cx| {
                    this.update_info = received.clone().filter(|(_, n)| *n > 0);
                    this.notify_update(received.map_or(0, |(_, n)| n), rebase, cx);
                    this.update_submodules_after_pull(cx);
                })
            },
            cx,
        );
    }

    pub fn push(&mut self, cx: &mut Context<Self>) {
        let set_upstream = self.info.as_ref().is_some_and(|i| i.upstream.is_none());
        let op = RemoteOp::Push { force_with_lease: false, set_upstream, tags: None, force: false, no_verify: false };
        let ahead = self.info.as_ref().map_or(0, |i| i.ahead as usize);
        let upstream = self.info.as_ref().and_then(|i| i.upstream.clone());
        let pushed = match upstream.as_deref().and_then(|u| u.split_once('/')) {
            Some((remote, branch)) => PushTarget { remote: remote.to_owned(), branch: branch.to_owned() },
            None => PushTarget { remote: String::new(), branch: self.branch_name().unwrap_or_default().to_owned() },
        };
        let to = upstream.unwrap_or_else(|| "the remote".into());
        self.pushed(op, push_notice(ahead, &to), pushed, cx);
    }

    /// What the Push dialog shows: where the branch goes and the commits that go with it.
    pub fn push_plan(&self, cx: &App) -> Task<IdeResult<PushPlan>> {
        let upstream = self.info.as_ref().is_some_and(|i| i.upstream.is_some());
        self.backend.call(cx, move |host, w| async move {
            let target = vcs::vcs_default_push_target(&host, &w, None, None)
                .await?
                .ok_or_else(|| ide_core::IdeError::new(ErrorKind::Unavailable, "No remote is configured to push to"))?;
            let range = if upstream { "@{u}..HEAD" } else { "HEAD" };
            let query = LogQuery { range: Some(range.into()), skip: 0, limit: 200, ..Default::default() };
            let commits = vcs::vcs_log(&host, &w, None, query).await?;
            let mut remotes: Vec<String> =
                vcs::vcs_remotes(&host, &w, None).await.unwrap_or_default().into_iter().map(|r| r.name).collect();
            remotes.sort_by_key(|r| *r != target.selection.remote);
            Ok(PushPlan {
                remotes,
                remote: target.selection.remote,
                branch: target.selection.branch,
                target: target.selection.target,
                set_upstream: target.set_upstream,
                commits,
                protected: crate::backend::effective_settings(&host, &w).vcs.git.protected_branches,
            })
        })
    }

    /// The commits a push of HEAD to `remote`/`target` sends: those its tracking branch lacks, else all of HEAD.
    pub fn outgoing(&self, remote: String, target: String, cx: &App) -> Task<IdeResult<Vec<Commit>>> {
        self.backend.call(cx, move |host, w| async move {
            let log = |range: String| {
                vcs::vcs_log(
                    &host,
                    &w,
                    None,
                    LogQuery { range: Some(range), skip: 0, limit: 200, ..Default::default() },
                )
            };
            match log(format!("{remote}/{target}..HEAD")).await {
                Ok(commits) => Ok(commits),
                Err(_) => log("HEAD".into()).await,
            }
        })
    }

    pub fn push_with(&mut self, plan: PushPlan, options: PushOptions, cx: &mut Context<Self>) {
        let tags = options.tags;
        let remote = options.remote.filter(|r| *r != plan.remote);
        let target =
            if remote.is_some() { options.target.or_else(|| Some(plan.target.clone())) } else { options.target };
        let pushed = PushTarget {
            remote: remote.clone().unwrap_or_else(|| plan.remote.clone()),
            branch: target.clone().unwrap_or_else(|| plan.target.clone()),
        };
        let (count, to) = (plan.commits.len(), format!("{}/{}", pushed.remote, pushed.branch));
        let op = match target {
            None => RemoteOp::Push {
                force_with_lease: options.force_with_lease,
                set_upstream: plan.set_upstream,
                tags,
                force: false,
                no_verify: options.no_verify,
            },
            Some(target) => RemoteOp::PushSelected {
                selection: PushSelection {
                    branch: plan.branch,
                    revision: None,
                    remote: remote.unwrap_or(plan.remote),
                    target,
                    special_ref: false,
                },
                force_with_lease: options.force_with_lease,
                set_upstream: plan.set_upstream,
                tags,
                no_verify: options.no_verify,
                inspected: None,
            },
        };
        self.pushed(op, push_notice(count, &to), pushed, cx);
    }

    fn notify_update(&self, count: usize, rebase: bool, cx: &mut Context<Self>) {
        let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) else { return };
        if count == 0 {
            return overlay.update(cx, |o, cx| o.notify(Level::Info, "All files are up-to-date", cx));
        }
        let how = if rebase { "rebase" } else { "merge" };
        let git = cx.entity();
        let workspace = self.workspace.clone();
        let view = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
            git.update(cx, |g, cx| g.show_update_info(cx));
            workspace.update(cx, |w, cx| w.show_tool(crate::workspace::ToolId::Git, cx)).ok();
        });
        let text = format!("Updated by {how}: {count} {}", if count == 1 { "commit" } else { "commits" });
        overlay.update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("View Commits", view)], cx));
    }

    /// Shows `text` as the notice of a finished operation.
    fn done(&self, text: String, cx: &mut Context<Self>) {
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.notify(Level::Info, text, cx));
        }
    }

    fn pushed(&mut self, op: RemoteOp, notice: String, target: PushTarget, cx: &mut Context<Self>) {
        self.remote_tracked("Pushing\u{2026}", op, false, cx, move |this, _, cx| {
            this.done(notice, cx);
            cx.emit(GitEvent::Pushed(target));
        });
    }

    fn remote(&mut self, label: &str, op: RemoteOp, notice: String, cx: &mut Context<Self>) {
        self.remote_tracked(label, op, false, cx, move |this, _, cx| this.done(notice, cx));
    }

    /// With `track`, `then` gets the commits the operation brought in as `from..to` and their number: `from` is where
    /// the branch met its upstream before the operation (HEAD without an upstream), `to` the upstream tip after it (HEAD without one).
    fn remote_tracked(
        &mut self,
        label: &str,
        op: RemoteOp,
        track: bool,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<(String, usize)>, &mut Context<Self>) + 'static,
    ) {
        if self.busy.is_some() {
            return;
        }
        let (tx, mut lines) = futures::channel::mpsc::unbounded::<String>();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let from = if track {
                let head = vcs::vcs_branch_info(&host, &w, None).await?.head_commit;
                match vcs::vcs_merge_base(&host, &w, None, "HEAD".into(), "@{u}".into()).await.ok().flatten() {
                    Some(base) => Some(base),
                    None => head,
                }
            } else {
                None
            };
            let out = Channel::new(move |line: String| {
                tx.unbounded_send(line).ok();
            });
            vcs::vcs_remote(&host, &w, None, RequestId::next(), op, out, None).await?;
            let Some(from) = from else { return Ok(None) };
            // The incoming commits only: up to the upstream, not to the local commits a rebase rewrites.
            let info = vcs::vcs_branch_info(&host, &w, None).await?;
            let tip = match &info.upstream {
                Some(up) => {
                    vcs::vcs_branches(&host, &w, None).await?.into_iter().find(|b| &b.name == up).map(|b| b.commit)
                }
                None => None,
            };
            let Some(to) = tip.filter(|t| !t.is_empty()).or(info.head_commit) else { return Ok(None) };
            let range = format!("{from}..{to}");
            let query = LogQuery { range: Some(range.clone()), skip: 0, limit: 0, ..Default::default() };
            let count = vcs::vcs_log(&host, &w, None, query).await.map_or(0, |l| l.len());
            Ok(Some((range, count)))
        });
        self.progress.clear();
        cx.spawn(async move |this, cx| {
            while let Some(line) = lines.next().await {
                this.update(cx, |this, cx| {
                    this.progress = line.trim().to_owned();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        self.exec(label, task, cx, move |this, range, cx| then(this, range, cx));
    }

    /// The log of the commits an update brought in (the web's Update Info tab).
    pub fn show_update_info(&mut self, cx: &mut Context<Self>) {
        let Some((range, _)) = self.update_info.clone() else { return };
        self.compare = None;
        let mut filter = self.filter.clone();
        filter.range = Some(range);
        self.set_filter(filter, cx);
    }

    pub fn end_update_info(&mut self, cx: &mut Context<Self>) {
        self.update_info = None;
        let mut filter = self.filter.clone();
        filter.range = None;
        self.set_filter(filter, cx);
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.mode = mode;
        if let Some(diff) = &self.diff {
            diff.state.update(cx, |s, cx| s.set_mode(mode, cx));
        }
        cx.notify();
    }

    /// Local History of `path`: its snapshots and labels, newest first.
    pub fn read_history(&self, path: PathBuf, cx: &App) -> Task<IdeResult<ide_workspace::DirectoryHistory>> {
        self.backend.call(cx, move |host, w| async move { ops::history::history_list_dir(&host, &w, path).await })
    }

    /// The Local History revisions of `path` in which `lines` of `text`, its text in the editor, were different.
    pub fn read_selection_history(
        &self,
        path: PathBuf,
        text: String,
        lines: (usize, usize),
        cx: &App,
    ) -> Task<IdeResult<Vec<(ide_workspace::HistoryEntry, String)>>> {
        self.backend.call(cx, move |host, w| async move {
            let entries = ops::history::history_list_dir(&host, &w, path).await?.entries;
            let read = |id: String| ops::doc::history_content(&host, &w, id);
            crate::difftab::block_revisions(&text, lines, entries, read).await
        })
    }

    /// A snapshot of `path` against the text on disk (nothing when the file is gone), or against the snapshot `newer`.
    pub fn read_history_sides(
        &self,
        path: PathBuf,
        id: String,
        newer: Option<String>,
        gone: bool,
        cx: &App,
    ) -> Task<IdeResult<(String, String)>> {
        self.backend.call(cx, move |host, w| async move {
            let old = ops::doc::history_content(&host, &w, id).await?;
            let new = match newer {
                Some(id) => ops::doc::history_content(&host, &w, id).await?,
                None if gone => String::new(),
                None => crate::backend::read_text(&host, &path).unwrap_or_default(),
            };
            Ok((old, new))
        })
    }

    /// Writes snapshots back (Revert, Restore), one after the other.
    pub fn restore_history(&self, files: Vec<(PathBuf, String)>, cx: &App) -> Task<IdeResult<()>> {
        self.backend.call(cx, move |host, w| async move {
            for (path, id) in files {
                ops::history::history_restore(&host, &w, path, id).await?;
            }
            Ok(())
        })
    }

    /// Local History > Put Label: a named point in the history of every file.
    pub fn put_label(&self, label: String, cx: &App) -> Task<IdeResult<()>> {
        self.backend.call(cx, move |host, w| async move { ops::history::history_put_label(&host, &w, label).await })
    }

    /// The text of `path` before and after commit `id` (`old` is the earlier path of a rename).
    pub fn read_commit_sides(
        &self,
        path: PathBuf,
        old: Option<PathBuf>,
        id: String,
        cx: &App,
    ) -> Task<IdeResult<(String, String)>> {
        self.read_rev_sides(path, old, format!("{id}^"), id, cx)
    }

    /// The text of `path` at revision `from` (under its earlier path `old`) and at `to`.
    pub fn read_rev_sides(
        &self,
        path: PathBuf,
        old: Option<PathBuf>,
        from: String,
        to: String,
        cx: &App,
    ) -> Task<IdeResult<(String, String)>> {
        self.backend.call(cx, move |host, w| async move {
            let old_path = old.unwrap_or_else(|| path.clone());
            let before = vcs::vcs_file_at(&host, &w, old_path, Some(from)).await.ok().flatten();
            let after = if to == crate::difftab::WORKING_TREE {
                ops::blocking(move || match path.try_exists() {
                    Ok(false) => Ok(None),
                    _ => ide_vfs::load_text(&path).map(|f| Some(f.text)),
                })
                .await?
            } else {
                vcs::vcs_file_at(&host, &w, path, Some(to)).await?
            };
            Ok((before.unwrap_or_default(), after.unwrap_or_default()))
        })
    }

    /// The two pictures of an image's diff, each absent where the image is not (added, deleted): between `revs`,
    /// or as `staging` says between HEAD, the index and the working tree.
    #[allow(clippy::type_complexity)]
    pub fn read_image_sides(
        &self,
        path: PathBuf,
        old: Option<PathBuf>,
        revs: Option<(String, String)>,
        staging: Staging,
        cx: &App,
    ) -> Task<IdeResult<(Option<(ImageFormat, Vec<u8>)>, Option<(ImageFormat, Vec<u8>)>)>> {
        self.backend.call(cx, move |host, w| async move {
            let decode = |url: Option<String>| url.as_deref().and_then(crate::difftab::decode_data_url);
            let (from, to) = match (revs, staging) {
                (Some((from, to)), _) => (from, Some(to).filter(|to| to != crate::difftab::WORKING_TREE)),
                (None, Staging::Staged) => ("HEAD".into(), Some(":0".into())),
                (None, Staging::Unstaged) => (":0".into(), None),
                (None, Staging::All) => ("HEAD".into(), None),
            };
            let old_path = old.unwrap_or_else(|| path.clone());
            let before = vcs::vcs_image_at(&host, &w, old_path, from).await.ok().flatten();
            let after = match to {
                Some(rev) => vcs::vcs_image_at(&host, &w, path, rev).await?,
                None => match ops::fs::fs_entry_kind(&host, path.clone()).await {
                    Ok(ide_vfs::EntryKind::File) => Some(ops::bytes::fs_read_image(&host, path).await?),
                    _ => None,
                },
            };
            Ok((decode(before), decode(after)))
        })
    }

    /// The two texts of the working tree diff of `path`: the committed one (under its earlier name `old` after a
    /// rename) and the working tree, or the index on one side as `staging` says. Read off the UI thread.
    pub fn read_sides(
        &self,
        path: PathBuf,
        old: Option<PathBuf>,
        staging: Staging,
        cx: &App,
    ) -> Task<IdeResult<(String, String)>> {
        let is_new = self.changes.iter().any(|c| {
            c.path.0 == path && matches!(c.unstaged.or(c.staged), Some(ChangeKind::Untracked | ChangeKind::Added))
        });
        self.backend.call(cx, move |host, w| async move {
            let at = |p: PathBuf, rev: &'static str| {
                let (host, w) = (&host, &w);
                async move { vcs::vcs_file_at(host, w, p, Some(rev.into())).await }
            };
            let committed = || async {
                match at(old.clone().unwrap_or_else(|| path.clone()), "HEAD").await {
                    Ok(text) => Ok(text.unwrap_or_default()),
                    Err(_) if is_new => Ok(String::new()),
                    Err(e) => Err(e),
                }
            };
            let disk = || match std::fs::read(&path) {
                _ if host.remote_link().is_some() => match crate::backend::read_text(&host, &path) {
                    Err(e) if e.kind != ErrorKind::NotFound => Err(e),
                    text => Ok(text.unwrap_or_default()),
                },
                Ok(bytes) => String::from_utf8(bytes)
                    .map_err(|_| ide_core::IdeError::new(ErrorKind::Unavailable, "Binary file: there is no text diff")),
                Err(_) => Ok(String::new()),
            };
            match staging {
                Staging::All => Ok((committed().await?, disk()?)),
                Staging::Staged => Ok((committed().await?, at(path.clone(), ":0").await?.unwrap_or_default())),
                Staging::Unstaged => Ok((at(path.clone(), ":0").await?.unwrap_or_default(), disk()?)),
            }
        })
    }

    /// Takes change `k` between the two texts of a diff into the index: from `to` on top of `base` when staging
    /// (`base` is what the index held), back to `base` when unstaging (`to` is what the index held). The diff the user
    /// saw is checked against the index first, so a change made meanwhile is never overwritten.
    pub fn change_index(
        &mut self,
        path: PathBuf,
        (base, to): (String, String),
        k: usize,
        unstage: bool,
        cx: &mut Context<Self>,
    ) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let Some(staged) = vcs::vcs_staged_text(&host, &w, path.clone()).await? else {
                return Err(ide_core::IdeError::new(
                    ErrorKind::Unavailable,
                    "The file is not in the index: stage the whole file",
                ));
            };
            let text = if unstage {
                (staged.text == to).then(|| crate::difftab::pick(&base, &to, |i| i != k))
            } else {
                (staged.text == base).then(|| crate::difftab::pick(&base, &to, |i| i == k))
            };
            let text = text.ok_or_else(|| {
                ide_core::IdeError::new(ErrorKind::Unavailable, "The index changed: the diff was reloaded")
            })?;
            vcs::vcs_save_staged_text(&host, &w, path, staged.version, text).await.map(|_| ())
        });
        let label = if unstage { "Unstaging the change\u{2026}" } else { "Staging the change\u{2026}" };
        self.exec(label, task, cx, |_, (), _| {});
    }

    pub fn show_file(&mut self, path: PathBuf, staged: bool, cx: &mut Context<Self>) {
        let shown = Shown::File { path: path.clone(), staged };
        self.shown = Some(shown.clone());
        let Some(status) = self.changes.iter().find(|c| c.path.0 == path) else { return };
        let rel = status.rel_path.clone();
        let depth = Path::new(&rel).components().count();
        let base = path.ancestors().nth(depth).unwrap_or(&path).to_path_buf();
        let target = path.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let patch = vcs::vcs_diff_text(&host, &w, target.clone(), staged).await?;
            let hunks = if staged {
                Vec::new()
            } else {
                let old = vcs::vcs_file_at(&host, &w, target.clone(), Some(":0".into())).await?.unwrap_or_default();
                let new = crate::backend::read_text(&host, &target).unwrap_or_default();
                vcs::vcs_diff_hunks(old, new).await
            };
            Ok((patch, hunks))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.shown.as_ref() != Some(&shown) {
                    return;
                }
                match result {
                    Ok((patch, hunks)) => {
                        let stage_path = (!staged).then_some(path);
                        this.set_diff(rel, &patch, base, stage_path, &hunks, cx);
                    }
                    Err(e) => this.output = e.message,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn reload_diff(&mut self, cx: &mut Context<Self>) {
        if let Some(Shown::File { path, staged }) = self.shown.clone() {
            let listed = self
                .changes
                .iter()
                .any(|c| c.path.0 == path && if staged { c.staged.is_some() } else { c.unstaged.is_some() });
            if listed {
                self.show_file(path, staged, cx);
            } else {
                (self.diff, self.shown) = (None, None);
            }
        }
    }

    fn set_diff(
        &mut self,
        title: String,
        patch: &str,
        base: PathBuf,
        stage_path: Option<PathBuf>,
        line_hunks: &[LineHunk],
        cx: &mut Context<Self>,
    ) {
        let files = DiffFile::parse(patch).unwrap_or_else(|e| {
            self.output = format!("Cannot show the diff: {e}");
            Vec::new()
        });
        let hunks = match (files.first(), &stage_path) {
            (Some(file), Some(_)) => hunk_map(patch, line_hunks, file.path().as_ref()),
            _ => Vec::new(),
        };
        let mode = self.mode;
        let state = cx.new(|cx| DiffState::new(files, cx).with_mode(mode));
        self.diff = Some(DiffView { title, state, base, stage_path, hunks });
    }

    /// Stages the changes of the saved file `path` that touch lines `start..start + lines` (a gutter change).
    pub fn stage_lines(&mut self, path: PathBuf, start: u32, lines: u32, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let index = vcs::vcs_file_at(&host, &w, path.clone(), Some(":0".into())).await?.unwrap_or_default();
            let disk = crate::backend::read_text(&host, &path).unwrap_or_default();
            let hunks = vcs::vcs_diff_hunks(index, disk).await;
            let end = start + lines.max(1);
            let indices: Vec<u32> = (0..hunks.len() as u32)
                .filter(|&i| {
                    let h = &hunks[i as usize];
                    h.start < end && start < h.start + h.lines.max(1)
                })
                .collect();
            if indices.is_empty() {
                return Err(ide_core::IdeError::new(ErrorKind::Unavailable, "Nothing to stage for this change"));
            }
            vcs::vcs_stage_hunks(&host, &w, path, indices).await
        });
        self.exec("Staging the change\u{2026}", task, cx, |_, (), _| {});
    }

    pub fn stage_hunk(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((path, indices)) =
            self.diff.as_ref().and_then(|d| Some((d.stage_path.clone()?, d.hunks.get(index)?.indices.clone())))
        else {
            return;
        };
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_stage_hunks(&host, &w, path, indices).await });
        self.exec("Staging the hunk\u{2026}", task, cx, |_, (), _| {});
    }

    /// The message of HEAD in the repository at `repo` (the primary one for `None`), whatever the log filter says.
    pub fn last_message(&self, repo: Option<PathBuf>, cx: &App) -> Task<Option<String>> {
        let query = LogQuery { limit: 1, range: Some("HEAD".into()), ..Default::default() };
        let task = self.backend.call(cx, move |host, w| async move { vcs::vcs_log(&host, &w, repo, query).await });
        cx.spawn(async move |_| task.await.ok()?.into_iter().next().map(|c| c.message))
    }

    /// Loads the first page of the log the first time it is shown.
    pub fn ensure_log(&mut self, cx: &mut Context<Self>) {
        if !self.log_wanted && self.repo == RepoState::Repo {
            self.load_log(true, cx);
        }
    }

    /// Loads the first page of the log, or the next one. A page from before the latest reset is
    /// dropped, and a "load more" asked during a reset runs after it.
    pub fn load_log(&mut self, reset: bool, cx: &mut Context<Self>) {
        self.load_log_sized(reset, PAGE, cx);
    }

    /// Starts over like `load_log(true)` but as far down as the log was already loaded.
    fn reload_log(&mut self, cx: &mut Context<Self>) {
        self.load_log_sized(true, (self.log.len() as u32).max(PAGE), cx);
    }

    fn load_log_sized(&mut self, reset: bool, limit: u32, cx: &mut Context<Self>) {
        self.log_wanted = true;
        let Some((generation, skip)) = self.log_gate.begin(reset, self.log.len() as u32) else { return };
        let mut query = self.filter.query(skip);
        query.limit = limit;
        query.branch = query.branch.map(|name| branch_ref(&self.branches, name));
        query.branches = query.branches.into_iter().map(|name| branch_ref(&self.branches, name)).collect();
        let picked = self.filter.authors();
        if !picked.is_empty() {
            let identities = self.identities();
            // Each picked person stands for all their identities.
            for other in picked.iter().flat_map(|p| people::others(p, identities.iter().map(String::as_str))) {
                if !picked.contains(&other) && !query.authors.contains(&other) {
                    query.authors.push(other);
                }
            }
        }
        let task = self.backend.call(cx, move |host, w| async move { vcs::vcs_log(&host, &w, None, query).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let (landed, more_now) = this.log_gate.finish(generation, reset);
                match (result, landed) {
                    (Ok(page), Landed::Replace) => {
                        this.log_more = page.len() as u32 == limit;
                        this.log = page;
                        this.graph.clear();
                        this.graph_state = graph::GraphState::default();
                        this.graph_epoch += 1;
                    }
                    (Ok(page), Landed::Append) => {
                        this.log_more = page.len() as u32 == PAGE;
                        this.log.extend(page);
                    }
                    (Err(e), Landed::Replace | Landed::Append) => this.output = e.message,
                    (_, Landed::Drop) => {}
                }
                if more_now {
                    this.load_log(false, cx);
                }
                this.pump_graph(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Lays out the commits that have no graph row yet on a background thread, one batch at a time.
    fn pump_graph(&mut self, cx: &mut Context<Self>) {
        if self.graph_busy || self.graph.len() >= self.log.len() {
            return;
        }
        self.graph_busy = true;
        let epoch = self.graph_epoch;
        let state = self.graph_state.clone();
        let remotes: Vec<String> = self.remotes.iter().map(|r| r.name.clone()).collect();
        let tail: Vec<_> = self.log[self.graph.len()..]
            .iter()
            .map(|c| {
                (
                    c.id.clone(),
                    c.graph_parents.clone().unwrap_or_else(|| c.parents.clone()),
                    c.graph_dashed.clone(),
                    graph::colour_branch(&c.containing_branches, &remotes).map(str::to_owned),
                )
            })
            .collect();
        let work = cx.background_spawn(async move {
            let nodes: Vec<graph::Node> = tail
                .iter()
                .map(|(id, parents, dashed, branch)| graph::Node { id, parents, dashed, branch: branch.as_deref() })
                .collect();
            graph::compute(&nodes, state)
        });
        cx.spawn(async move |this, cx| {
            let (rows, state) = work.await;
            this.update(cx, |this, cx| {
                this.graph_busy = false;
                if this.graph_epoch == epoch {
                    this.graph.extend(rows);
                    this.graph_state = state;
                }
                this.pump_graph(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Replaces the filters and reloads the log from the top.
    pub fn set_filter(&mut self, filter: LogFilter, cx: &mut Context<Self>) {
        if filter == self.filter {
            return;
        }
        self.filter = filter;
        if let Some(root) = &self.key {
            for path in self.filter.path.iter_mut().chain(&mut self.filter.more_paths) {
                *path = ide_core::host_path::join(root, path.as_str()).to_string_lossy().into_owned();
            }
        }
        self.load_log(true, cx);
        cx.notify();
    }

    /// The author identities known so far, those of the loaded commits first (newest first).
    fn identities(&self) -> Vec<String> {
        let mut commits: Vec<&Commit> = self.log.iter().collect();
        commits.sort_by(|a, b| b.time_ms.total_cmp(&a.time_ms));
        let loaded = commits.into_iter().map(|c| format!("{} <{}>", c.author, c.email));
        loaded.chain(self.users.iter().cloned()).collect()
    }

    /// The people the User filter offers.
    pub fn people(&self) -> Vec<String> {
        people::labels(self.identities().iter().map(String::as_str))
    }

    /// The authors of the repository, for the User filter.
    /// Loads the authors when none are known yet, as before the first commit.
    pub fn want_users(&mut self, cx: &mut Context<Self>) {
        if self.users.is_empty() {
            self.load_users(cx);
        }
    }

    pub fn load_users(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, move |host, w| async move { vcs::vcs_log_users(&host, &w, None).await });
        cx.spawn(async move |this, cx| {
            let users = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.users = users;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Copy Commit Message: the whole messages of `ids`, the newest first, with an empty line between them.
    pub fn copy_messages(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let known: Vec<(String, Option<String>)> = self
            .log
            .iter()
            .filter(|c| ids.contains(&c.id))
            .map(|c| (c.id.clone(), (!c.message_truncated).then(|| c.message.clone())))
            .collect();
        let task = self.backend.call(cx, move |host, w| async move {
            let mut texts = Vec::new();
            for (id, message) in known {
                let message = match message {
                    Some(message) => message,
                    None => vcs::vcs_log_details(&host, &w, None, id).await?.message,
                };
                texts.push(message.trim().to_owned());
            }
            Ok(texts.join("\n\n"))
        });
        cx.spawn(async move |this, cx| {
            let text = task.await;
            this.update(cx, |this, cx| match text {
                Ok(text) if text.is_empty() => {}
                Ok(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Err(e) => this.fail(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    fn load_containing(&mut self, id: String, cx: &mut Context<Self>) {
        self.containing = None;
        let ask = vec![id.clone()];
        let task = self.backend.call(cx, move |host, w| async move {
            vcs::vcs_log_details_batch(&host, &w, None, ask, RequestId::next()).await
        });
        cx.spawn(async move |this, cx| {
            let found = task.await.ok().and_then(|mut d| d.pop()).map(|d| d.containing_branches);
            this.update(cx, |this, cx| {
                if this.selected.as_ref() == Some(&id) {
                    this.containing = found;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn show_commit(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id.clone());
        self.commit_files.clear();
        self.load_containing(id.clone(), cx);
        let files = self.backend.call(cx, {
            let id = id.clone();
            move |host, w| async move { vcs::vcs_commit_files(&host, &w, None, id).await }
        });
        let wanted = id.clone();
        cx.spawn(async move |this, cx| {
            let files = files.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.selected.as_deref() == Some(wanted.as_str()) {
                    this.commit_files = files;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

/// What the filter bar of the log asks for; `Default` shows everything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LogFilter {
    pub text: String,
    pub regex: bool,
    pub match_case: bool,
    pub branch: Option<String>,
    /// Branches shown next to `branch`; empty without one.
    pub more_branches: Vec<String>,
    pub author: Option<String>,
    /// More authors next to the first, picked in Select… of the filter.
    pub more_authors: Vec<String>,
    pub since_ms: Option<f64>,
    /// Exclusive: the day after the chosen "To" date.
    pub until_ms: Option<f64>,
    /// What the Date button shows.
    pub date_label: Option<String>,
    pub path: Option<String>,
    /// Paths shown next to `path`; empty without one.
    pub more_paths: Vec<String>,
    /// File history: `path` is one file and the log follows its renames.
    pub follow: bool,
    /// A revision range such as `main..topic` (branch comparison).
    pub range: Option<String>,
    /// The Sort menu of the log: topological, by commit date or incoming commits first.
    pub order: ide_vcs::LogOrder,
    pub first_parent: bool,
    pub no_merges: bool,
}

impl LogFilter {
    /// Replaces the Branch filter; an empty list shows every branch.
    pub fn set_branches(&mut self, branches: Vec<String>) {
        let mut branches = branches.into_iter();
        self.branch = branches.next();
        self.more_branches = branches.collect();
    }

    /// Replaces the Paths filter; an empty list clears it.
    pub fn set_paths(&mut self, paths: Vec<String>) {
        let mut paths = paths.into_iter();
        self.path = paths.next();
        self.more_paths = paths.collect();
        self.follow = false;
    }

    pub fn query(&self, skip: u32) -> LogQuery {
        let text = self.text.trim();
        LogQuery {
            skip,
            limit: PAGE,
            text: (!text.is_empty()).then(|| text.to_owned()),
            text_regex: self.regex,
            text_match_case: self.match_case,
            branch: self.branch.clone(),
            branches: self.more_branches.clone(),
            author: self.author.clone(),
            authors: self.more_authors.clone(),
            authors_exact: true,
            since_ms: self.since_ms,
            until_ms: self.until_ms,
            range: self.range.clone(),
            paths: self.path.iter().chain(&self.more_paths).map(|p| ide_core::IpcPath(PathBuf::from(p))).collect(),
            follow: self.follow,
            order: self.order,
            first_parent: self.first_parent,
            no_merges: self.no_merges,
            ..Default::default()
        }
    }

    /// Every branch the filter names, the first one first.
    pub fn branches(&self) -> Vec<String> {
        self.branch.iter().chain(&self.more_branches).cloned().collect()
    }

    pub fn authors(&self) -> Vec<String> {
        self.author.iter().chain(&self.more_authors).cloned().collect()
    }

    pub fn set_authors(&mut self, mut names: Vec<String>) {
        self.more_authors = names.split_off(names.len().min(1));
        self.author = names.pop();
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The full ref of the branch `name`, as git reads a bare name that is also a tag as the tag. Anything but a
/// known branch (`HEAD`) stays as it is.
fn branch_ref(branches: &[Branch], name: String) -> String {
    match branches.iter().filter(|b| b.name == name).min_by_key(|b| b.remote) {
        Some(b) => format!("refs/{}/{name}", if b.remote { "remotes" } else { "heads" }),
        None => name,
    }
}

/// Where a push goes and what goes with it.
#[derive(Clone)]
pub struct PushPlan {
    pub remote: String,
    pub branch: Option<String>,
    pub target: String,
    pub set_upstream: bool,
    pub commits: Vec<Commit>,
    /// Every configured remote, the planned one first.
    pub remotes: Vec<String>,
    /// Settings > Version Control > Git > Protected branches.
    pub protected: String,
}

#[derive(Clone, Default)]
pub struct PushOptions {
    /// Push dialog › Push tags: all of them or those of the current branch (`--follow-tags`).
    pub tags: Option<PushTags>,
    /// A remote other than the planned one.
    pub remote: Option<String>,
    pub no_verify: bool,
    pub force_with_lease: bool,
    /// A branch on the remote other than the planned one.
    pub target: Option<String>,
}

fn push_notice(count: usize, to: &str) -> String {
    match count {
        0 => format!("Pushed to {to}"),
        1 => format!("Pushed 1 commit to {to}"),
        n => format!("Pushed {n} commits to {to}"),
    }
}

/// The changes a rollback of `selected` takes. A file is matched exactly and a folder takes the changes under it,
/// but a submodule whose pointer moved is matched exactly too: the files inside it belong to its own repository,
/// and a rollback of the pointer must not discard or delete them.
fn rollback_hits<'a>(
    changes: &'a [FileStatus],
    selected: &[PathBuf],
    is_submodule: impl Fn(&Path) -> bool,
) -> Vec<&'a FileStatus> {
    let pointer = |p: &PathBuf| is_submodule(p) && changes.iter().any(|c| c.path.0 == *p);
    changes
        .iter()
        .filter(|c| selected.iter().any(|p| c.path.0 == *p || (c.path.0.starts_with(p) && !pointer(p))))
        .collect()
}

/// The commits of one Commit, by repository (`None` for the primary one).
struct Commits {
    made: Vec<Option<PathBuf>>,
    stopped: Option<StoppedCommit>,
}

/// Where a commit in several repositories ended early.
struct StoppedCommit {
    /// The repository whose commit failed; none when the commit was cancelled between two.
    at: Vec<PathBuf>,
    /// The repositories the commit never reached.
    rest: Vec<PathBuf>,
    error: ide_core::IdeError,
}

/// Makes the planned commits one after another; the first that fails, or a cancellation, ends them. An only commit fails with its own error.
async fn commit_planned(
    host: &ide_host::Host,
    w: &str,
    planned: Vec<(Option<PathBuf>, CommitOptions)>,
    message: String,
    request: RequestId,
    stop: &CancellationToken,
) -> IdeResult<Commits> {
    let roots: Vec<_> = planned.iter().map(|(root, _)| root.clone()).collect();
    let rest = |i: usize| roots[i..].iter().flatten().cloned().collect();
    let mut made = Vec::new();
    for (i, (root, options)) in planned.into_iter().enumerate() {
        if roots.len() > 1 && stop.is_cancelled() {
            let stopped = StoppedCommit { at: Vec::new(), rest: rest(i), error: ide_core::IdeError::cancelled() };
            return Ok(Commits { made, stopped: Some(stopped) });
        }
        if let Err(error) = vcs::vcs_commit(host, w, root.clone(), message.clone(), options, request).await {
            if roots.len() == 1 {
                return Err(error);
            }
            let stopped = StoppedCommit { at: root.into_iter().collect(), rest: rest(i + 1), error };
            return Ok(Commits { made, stopped: Some(stopped) });
        }
        made.push(root);
    }
    Ok(Commits { made, stopped: None })
}

/// The commit of each repository that has something to commit, submodules before their parents.
async fn commit_plan(
    host: &ide_host::Host,
    w: &str,
    roots: &[PathBuf],
    include: Option<Vec<PathBuf>>,
    mut options: CommitOptions,
    merging: bool,
) -> IdeResult<Vec<(Option<PathBuf>, CommitOptions)>> {
    if roots.len() <= 1 {
        if let Some(include) = include {
            plan_ticked(&ops::vcs::vcs_status(host, w).await?, &include, &mut options);
        }
        return Ok(vec![(None, options)]);
    }
    let status = ops::vcs::vcs_status(host, w).await?;
    let own = |root: Option<&PathBuf>| -> Vec<FileStatus> {
        status.iter().filter(|c| submodules::owner_of(roots, &c.path.0) == root.or(roots.first())).cloned().collect()
    };
    if merging {
        // The merge state is the primary repository's: its commit takes only that repository's index.
        if let Some(include) = &include {
            plan_ticked(&own(None), include, &mut options);
        }
        return Ok(vec![(None, options)]);
    }
    let files: Vec<PathBuf> = match &include {
        Some(include) => include.clone(),
        None => status.iter().filter(|c| c.staged.is_some()).map(|c| c.path.0.clone()).collect(),
    };
    let mut planned = Vec::new();
    for (root, files) in commit_targets(roots, &files, options.amend)? {
        let mut options = options.clone();
        if include.is_some() {
            plan_ticked(&own(root.as_ref()), &files, &mut options);
        }
        planned.push((root, options));
    }
    Ok(planned)
}

/// The files over `limit` bytes, as each repository would commit them.
async fn large_files(
    host: &ide_host::Host,
    w: &str,
    roots: &[PathBuf],
    include: Vec<PathBuf>,
    staged: bool,
    limit: u64,
) -> IdeResult<Vec<ide_vcs::LargeCommitFile>> {
    let status = ops::vcs::vcs_status(host, w).await?;
    let mut found = Vec::new();
    for (root, files) in commit_targets(roots, &include, false)? {
        let Some(root) = root else { continue };
        let own: Vec<FileStatus> =
            status.iter().filter(|c| submodules::owner_of(roots, &c.path.0) == Some(&root)).cloned().collect();
        let mut options = CommitOptions::default();
        if !staged {
            plan_ticked(&own, &files, &mut options);
        }
        found.extend(vcs::vcs_commit_large_files(host, w, root, files, options, limit, RequestId::next()).await?);
    }
    Ok(found)
}

/// The repositories to commit in. With no files, an amend goes to the primary repository (`None`); anything
/// else has nothing to commit.
const NOTHING_SELECTED: &str = "Nothing is selected to commit";

fn commit_targets(
    roots: &[PathBuf],
    files: &[PathBuf],
    message_only: bool,
) -> IdeResult<Vec<(Option<PathBuf>, Vec<PathBuf>)>> {
    let groups = submodules::by_repository(roots, files);
    if !groups.is_empty() {
        return Ok(groups.into_iter().map(|(r, f)| (Some(r), f)).collect());
    }
    if message_only {
        return Ok(vec![(None, Vec::new())]);
    }
    Err(ide_core::IdeError::new(ErrorKind::Unavailable, NOTHING_SELECTED))
}

/// Stages every ticked file that has working tree changes and leaves the unticked staged ones out,
/// with the old name of a staged rename: committing only its deletion would drop the file.
fn plan_ticked(status: &[FileStatus], include: &[PathBuf], options: &mut CommitOptions) {
    for c in status {
        if include.contains(&c.path.0) {
            if c.unstaged.is_some() {
                options.stage.push(c.path.clone());
            }
        } else if c.staged.is_some() {
            options.exclude.push(c.path.clone());
            let root = c.path.0.ancestors().nth(Path::new(&c.rel_path).components().count());
            if let (Some(root), Some(from)) = (root, &c.renamed_from) {
                options.exclude.push(ide_core::IpcPath(root.join(from)));
            }
        }
    }
}

/// What `commit_with` commits and how.
#[derive(Clone, Default)]
pub struct CommitRequest {
    pub message: String,
    pub amend: bool,
    pub sign_off: bool,
    pub author: Option<String>,
    pub no_hooks: bool,
    /// The ticked files of the Commit window; `None` commits the index as it is.
    pub include: Option<Vec<PathBuf>>,
    /// Push once the commit is made.
    pub push: bool,
}

impl CommitRequest {
    fn options(&self) -> CommitOptions {
        CommitOptions {
            amend: self.amend,
            sign_off: self.sign_off,
            author: self.author.clone().filter(|a| !a.trim().is_empty()),
            run_hooks: !self.no_hooks,
            ..Default::default()
        }
    }
}

/// A Cherry-pick or Revert is waiting for its conflicts or its commit.
fn stopped_operation(info: Option<&BranchInfo>) -> bool {
    info.is_some_and(|i| matches!(i.operation.as_deref(), Some("cherry-pick" | "revert")))
}

/// The change list a file belongs to: its own, or the active one.
pub fn list_of<'a>(state: &'a ChangelistState, rel: &str) -> &'a str {
    state.files.get(rel).filter(|id| state.lists.iter().any(|l| &l.id == *id)).unwrap_or(&state.active)
}

pub fn move_files(state: &mut ChangelistState, rels: &[String], id: &str) {
    if state.lists.iter().any(|l| l.id == id) {
        for rel in rels {
            state.files.insert(rel.clone(), id.to_owned());
        }
    }
}

/// Adds a list named `name` and returns its id.
pub fn add_list(state: &mut ChangelistState, name: &str) -> String {
    let n = state.lists.iter().filter_map(|l| l.id.strip_prefix("list-")?.parse::<u32>().ok()).max().unwrap_or(0) + 1;
    let id = format!("list-{n}");
    state.lists.push(ide_vcs::Changelist {
        id: id.clone(),
        name: name.trim().to_owned(),
        comment: String::new(),
        applied_commit: None,
    });
    id
}

/// Moves `rels` to the list named `name` (in any case), adding it when there is none.
pub fn move_to_named(state: &mut ChangelistState, rels: &[String], name: &str) {
    if rels.is_empty() {
        return;
    }
    let known = state.lists.iter().find(|l| l.name.to_lowercase() == name.trim().to_lowercase()).map(|l| l.id.clone());
    let id = known.unwrap_or_else(|| add_list(state, name));
    move_files(state, rels, &id);
}

/// Removes a list that is not the active one; its files go back to the active list.
pub fn remove_list(state: &mut ChangelistState, id: &str) -> bool {
    if id == state.active || !state.lists.iter().any(|l| l.id == id) {
        return false;
    }
    state.lists.retain(|l| l.id != id);
    state.files.retain(|_, v| v != id);
    true
}

fn history_file(backend: &Backend, root: &Path) -> PathBuf {
    keyed_file(backend, root, "commit-messages")
}

fn load_json<T: serde::de::DeserializeOwned>(file: &Path) -> Option<T> {
    std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn keyed_file(backend: &Backend, root: &Path, dir: &str) -> PathBuf {
    let hash = root
        .to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    backend.dirs.data.join(dir).join(format!("{hash:016x}.json"))
}

fn key_history(backend: &Backend, root: Option<&Path>) -> Vec<String> {
    root.and_then(|r| std::fs::read(history_file(backend, r)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_history(backend: &Backend, root: Option<&Path>, history: &[String]) {
    let Some(root) = root else { return };
    let file = history_file(backend, root);
    let bytes = serde_json::to_vec(history).unwrap_or_default();
    if let Err(e) = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, bytes)) {
        tracing::warn!("commit message history {}: {e}", file.display());
    }
}

/// `-a,b +c,d` of a hunk header: the first old line and the new range.
fn parse_header(header: &str) -> Option<(usize, usize, usize)> {
    let mut parts = header.split_whitespace();
    let range = |s: &str| {
        let (start, len) = s.split_once(',').unwrap_or((s, "1"));
        Some((start.parse::<usize>().ok()?, len.parse::<usize>().ok()?))
    };
    let (old, _) = range(parts.next()?.strip_prefix('-')?)?;
    let (new, len) = range(parts.next()?.strip_prefix('+')?)?;
    Some((old, new, len))
}

/// One entry per hunk of `patch` with the backend hunks (which are never merged the way git's
/// context merges them) whose new-side lines fall inside it.
fn hunk_map(patch: &str, line_hunks: &[LineHunk], path: &str) -> Vec<Hunk> {
    patch
        .lines()
        .filter_map(|l| l.strip_prefix("@@ ").and_then(parse_header))
        .map(|(old, new, len)| {
            let (from, to) = (new.saturating_sub(1) as u32, (new.saturating_sub(1) + len) as u32);
            let indices =
                (0..line_hunks.len() as u32).filter(|&i| (from..=to).contains(&line_hunks[i as usize].start)).collect();
            let marker = if len > 0 {
                DiffLinePosition::new(path.to_owned(), DiffSide::Modified, new)
            } else {
                DiffLinePosition::new(path.to_owned(), DiffSide::Original, old)
            };
            Hunk { marker, indices }
        })
        .collect()
}

/// What a checkout that did not simply succeed has to say; empty when it did.
fn blocked(outcome: &CheckoutOutcome) -> String {
    match outcome {
        CheckoutOutcome::Done => String::new(),
        CheckoutOutcome::LocalChanges { files } => format!(
            "Checkout blocked: your local changes to these files would be overwritten. Nothing was changed.\n{}",
            files.join("\n")
        ),
        CheckoutOutcome::UntrackedFiles { files, .. } => format!(
            "Checkout blocked: untracked files would be overwritten or removed. Nothing was changed.\n{}",
            files.join("\n")
        ),
        other => format!("Checkout did not finish cleanly: {other:?}"),
    }
}

/// `2024-05-17` for a Unix time in milliseconds (UTC).
pub fn date(ms: f64) -> String {
    let days = (ms / 86_400_000.0).floor() as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

const DAY_MS: f64 = 86_400_000.;

/// `2024-05-17` to the start of that day, Unix milliseconds (UTC), as the log's date range dialog reads it.
pub fn parse_day(text: &str) -> Option<f64> {
    let mut parts = text.trim().split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    // A day the month does not have (2024-02-31) would roll over: reject it.
    (date(days as f64 * DAY_MS).ends_with(&format!("-{m:02}-{d:02}"))).then_some(days as f64 * DAY_MS)
}

/// The range of the date dialog: `after` inclusive, `before` the day after the chosen "To" date.
pub fn day_range(from: &str, to: &str) -> Result<(Option<f64>, Option<f64>), &'static str> {
    let day =
        |text: &str| if text.trim().is_empty() { Ok(None) } else { parse_day(text).map(Some).ok_or("Use YYYY-MM-DD") };
    let (after, before) = (day(from)?, day(to)?.map(|t| t + DAY_MS));
    match (after, before) {
        (None, None) => Err("Choose a start or end date"),
        (Some(a), Some(b)) if a >= b => Err("The start date is after the end date"),
        _ => Ok((after, before)),
    }
}

pub fn range_label(after: Option<f64>, before: Option<f64>) -> String {
    match (after, before) {
        (Some(a), Some(b)) => format!("{} \u{2013} {}", date(a), date(b - DAY_MS)),
        (Some(a), None) => format!("after {}", date(a)),
        (None, Some(b)) => format!("until {}", date(b - DAY_MS)),
        (None, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{Landed, LogGate};

    #[test]
    fn nothing_selected_commits_only_a_message_only_commit() {
        let roots: Vec<PathBuf> = ["/p", "/p/lib"].map(PathBuf::from).to_vec();
        assert!(commit_targets(&roots, &[], false).is_err());
        assert_eq!(commit_targets(&roots, &[], true).unwrap(), [(None, Vec::new())]);
        let files = vec![PathBuf::from("/p/lib/x")];
        let targets = commit_targets(&roots, &files, false).unwrap();
        assert_eq!(targets, [(Some(PathBuf::from("/p/lib")), files)]);
    }

    #[test]
    fn day_ranges_follow_the_web_dialog() {
        assert_eq!(parse_day("1970-01-02"), Some(DAY_MS));
        assert_eq!(parse_day("2024-02-31"), None);
        assert_eq!(parse_day("24-1-1"), None);
        let (a, b) = day_range("2024-05-01", "2024-05-17").unwrap();
        assert_eq!(range_label(a, b), "2024-05-01 \u{2013} 2024-05-17");
        assert_eq!(b.unwrap() - parse_day("2024-05-17").unwrap(), DAY_MS);
        assert_eq!(day_range("", ""), Err("Choose a start or end date"));
        assert_eq!(day_range("2024-05-17", "2024-05-01"), Err("The start date is after the end date"));
        assert_eq!(range_label(day_range("2024-05-01", "").unwrap().0, None), "after 2024-05-01");
        assert_eq!(range_label(None, day_range("", "2024-05-01").unwrap().1), "until 2024-05-01");
    }
    use core::prelude::v1::test;

    fn line(start: u32) -> LineHunk {
        LineHunk {
            kind: ide_vcs::HunkKind::Modified,
            start,
            lines: 1,
            old_start: start,
            old_lines: 1,
            old_text: String::new(),
        }
    }

    #[test]
    fn change_lists_assign_add_and_remove() {
        let mut state = ChangelistState::initial();
        assert_eq!(list_of(&state, "a.txt"), "default");
        let id = add_list(&mut state, " Work ");
        assert_eq!(state.lists[1].name, "Work");
        move_files(&mut state, &["a.txt".into()], &id);
        move_files(&mut state, &["b.txt".into()], "nope");
        assert_eq!((list_of(&state, "a.txt"), list_of(&state, "b.txt")), (id.as_str(), "default"));
        assert!(!remove_list(&mut state, "default"));
        assert!(remove_list(&mut state, &id));
        assert_eq!(list_of(&state, "a.txt"), "default");
    }

    #[test]
    fn dates_are_civil_utc() {
        assert_eq!(date(0.0), "1970-01-01");
        assert_eq!(date(1_715_904_000_000.0), "2024-05-17");
        assert_eq!(date(951_782_400_000.0), "2000-02-29");
    }

    #[test]
    fn header_numbers_default_to_one_line() {
        assert_eq!(parse_header("-3,5 +4 @@ fn x"), Some((3, 4, 1)));
        assert_eq!(parse_header("-0,0 +1,3 @@"), Some((0, 1, 3)));
        assert_eq!(parse_header("nonsense"), None);
    }

    #[test]
    fn backend_hunks_land_in_the_git_hunk_that_covers_them() {
        let patch = "diff --git a/f b/f\n@@ -1,6 +1,6 @@\n x\n@@ -30,5 +30,5 @@\n y\n";
        let hunks = hunk_map(patch, &[line(1), line(3), line(31)], "f");
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].indices, vec![0, 1]);
        assert_eq!(hunks[1].indices, vec![2]);
    }

    #[test]
    fn a_page_asked_before_a_reset_never_lands_after_it() {
        let mut gate = LogGate::default();
        let (g1, _) = gate.begin(true, 0).unwrap();
        assert_eq!(gate.finish(g1, true), (Landed::Replace, false));
        let (gm, skip) = gate.begin(false, 50).unwrap();
        assert_eq!(skip, 50);
        let (g2, _) = gate.begin(true, 50).unwrap();
        // the old page overtakes the reset: dropped, and asked again after the reset
        assert_eq!(gate.finish(gm, false), (Landed::Drop, false));
        assert_eq!(gate.finish(g2, true), (Landed::Replace, true));
        let (_, skip) = gate.begin(false, 50).unwrap();
        assert_eq!(skip, 50);
    }

    #[test]
    fn a_reset_that_finishes_first_still_gets_its_page() {
        let mut gate = LogGate::default();
        let (g1, _) = gate.begin(true, 0).unwrap();
        gate.finish(g1, true);
        let (gm, _) = gate.begin(false, 50).unwrap();
        let (g2, _) = gate.begin(true, 50).unwrap();
        assert_eq!(gate.finish(g2, true), (Landed::Replace, false));
        assert_eq!(gate.finish(gm, false), (Landed::Drop, true));
    }

    #[test]
    fn more_asked_during_a_reset_waits_and_a_stale_reset_is_dropped() {
        let mut gate = LogGate::default();
        let (g1, _) = gate.begin(true, 0).unwrap();
        let (g2, _) = gate.begin(true, 0).unwrap();
        assert_eq!(gate.begin(false, 0), None);
        assert_eq!(gate.finish(g2, true), (Landed::Replace, true));
        assert_eq!(gate.finish(g1, true), (Landed::Drop, false));
        assert!(gate.begin(false, 50).is_some());
        assert_eq!(gate.begin(false, 50), None);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Landed {
    Replace,
    Append,
    Drop,
}

/// Orders the pages of the log: replies arrive in any order, only the latest reset and a page
/// that was asked after it may change the list.
#[derive(Default)]
pub struct LogGate {
    generation: u64,
    resetting: bool,
    loading_more: bool,
    queued_more: bool,
}

impl LogGate {
    /// `(generation, skip)` to request, or `None` when the request waits or is a duplicate.
    pub fn begin(&mut self, reset: bool, len: u32) -> Option<(u64, u32)> {
        if reset {
            self.generation += 1;
            self.resetting = true;
            return Some((self.generation, 0));
        }
        if self.resetting {
            self.queued_more = true;
            return None;
        }
        if self.loading_more {
            return None;
        }
        self.loading_more = true;
        Some((self.generation, len))
    }

    /// What to do with the reply, and whether a waiting "load more" can start now.
    pub fn finish(&mut self, generation: u64, reset: bool) -> (Landed, bool) {
        if reset {
            if generation != self.generation {
                return (Landed::Drop, false);
            }
            self.resetting = false;
            return (Landed::Replace, std::mem::take(&mut self.queued_more));
        }
        self.loading_more = false;
        if generation != self.generation {
            // The list was reset while this page was on its way: ask again once it is current.
            self.queued_more |= self.resetting;
            return (Landed::Drop, !self.resetting);
        }
        (Landed::Append, false)
    }
}
