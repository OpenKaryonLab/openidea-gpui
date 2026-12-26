//! The per-branch menu shared by the branch popup and the branches pane of the log.

use super::{Git, GitEvent};
use crate::ctxpop::Row;
use crate::difftab::ChainFile;
use crate::plugins::ui;
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops::Channel;
use ide_host::ops::vcs::commands as vcs;
use ide_plugin::{GitActionBranch, GitActionCommit, GitActionContext};
use ide_vcs::{Branch, BranchUpdateStatus};

pub const CHECKOUT: usize = 0;
pub const NEW_FROM: usize = 1;
pub const REBASE: usize = 2;
pub const MERGE: usize = 3;
pub const RENAME: usize = 4;
pub const DELETE: usize = 5;
pub const PUSH: usize = 6;
pub const UPDATE: usize = 7;
pub const COMPARE: usize = 8;
pub const FAVORITE: usize = 9;
pub const NEW_WORKTREE: usize = 10;
pub const COPY_NAME: usize = 11;
pub const FILE_DIFF: usize = 12;

/// The first of the plugins' entries.
const PLUGIN: usize = 100;

/// Entries of the web's branch menu that have a host operation.
pub fn rows(b: &Branch, current: Option<&str>, favorite: bool) -> Vec<Row> {
    let cur = current.unwrap_or("HEAD");
    let mut rows = vec![
        Row::item(CHECKOUT, "Checkout").when(!b.current),
        Row::item(NEW_FROM, crate::locale::message("New Branch from '{branch}'\u{2026}", "branch", &b.name)),
        Row::item(NEW_WORKTREE, crate::locale::message("New Worktree from '{branch}'\u{2026}", "branch", &b.name)),
        Row::Sep,
        Row::item(COMPARE, crate::locale::message("Compare with '{current}'", "current", cur))
            .when(!b.current && current.is_some()),
        Row::item(
            REBASE,
            crate::locale::messages(
                "Rebase '{current}' onto '{branch}'\u{2026}",
                &[("current", cur), ("branch", &b.name)],
            ),
        )
        .when(!b.current && current.is_some()),
        Row::item(
            MERGE,
            crate::locale::messages("Merge '{branch}' into '{current}'", &[("branch", &b.name), ("current", cur)]),
        )
        .when(!b.current && current.is_some()),
        Row::Sep,
    ];
    if !b.remote {
        rows.push(Row::item(UPDATE, "Update").when(b.upstream.is_some()));
        rows.push(Row::item(RENAME, "Rename\u{2026}"));
    }
    rows.push(Row::item(COPY_NAME, "Copy Branch Name"));
    rows.push(Row::item(FAVORITE, if favorite { "Remove from Favorites" } else { "Add to Favorites" }));
    if b.current {
        rows.push(Row::item(PUSH, "Push\u{2026}"));
    } else if !b.remote {
        rows.push(Row::item(DELETE, "Delete\u{2026}"));
    }
    rows
}

const DEFAULT_FAVORITES: [&str; 2] = ["main", "master"];

impl Git {
    /// The menu of branch `b`, with what plugins add to it.
    pub(super) fn branch_rows(&self, b: &Branch, cx: &App) -> Vec<Row> {
        let current = self.info.as_ref().and_then(|i| i.head.clone());
        let mut rows = rows(b, current.as_deref(), self.is_favorite(b));
        let entries = ui::git_menu(ui::GIT_BRANCH, &self.backend, cx);
        if !entries.is_empty() {
            rows.push(Row::Sep);
            rows.extend(ui::rows(&entries, PLUGIN));
        }
        rows
    }

    /// Runs a plugin's entry of the branches popup, or of the menu of branch `b`.
    pub(super) fn run_plugin_entry(
        &self,
        entry: &ui::MenuEntry,
        b: Option<&Branch>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let all = self.roots.iter().map(|r| r.root.0.clone());
        let repositories: Vec<_> = if b.is_some() { self.key.iter().cloned().collect() } else { all.collect() };
        let branch = b.map(|b| GitActionBranch {
            name: b.name.clone(),
            full_ref: format!("refs/{}/{}", if b.remote { "remotes" } else { "heads" }, b.name),
            remote: b.remote,
        });
        let repositories = repositories.iter().map(|r| r.to_string_lossy().into_owned()).collect();
        let git = Some(GitActionContext { repositories, branch, commits: Vec::new() });
        window.dispatch_action(Box::new(ui::RunCommand { git, ..entry.action(None, &[]) }), cx);
    }

    /// Runs a plugin's entry of the menu of commits; `ids` are of the shown log.
    pub(super) fn run_plugin_commits(&self, entry: &ui::MenuEntry, ids: &[String], window: &mut Window, cx: &mut App) {
        let Some(repository) = self.key.as_ref().map(|k| k.to_string_lossy().into_owned()) else { return };
        let picked = self.log.iter().filter(|c| ids.contains(&c.id));
        let commits = picked
            .map(|c| GitActionCommit {
                repository: repository.clone(),
                hash: c.id.to_lowercase(),
                subject: c.summary.clone(),
            })
            .collect();
        let git = Some(GitActionContext { repositories: vec![repository], branch: None, commits });
        window.dispatch_action(Box::new(ui::RunCommand { git, ..entry.action(None, &[]) }), cx);
    }

    /// The user's list, or `main` / `master` (local and remote) until they edit it.
    pub fn is_favorite(&self, b: &Branch) -> bool {
        match &self.favorites {
            Some(list) => list.contains(&b.name),
            None => {
                let short = if b.remote { b.name.split_once('/').map_or(b.name.as_str(), |(_, n)| n) } else { &b.name };
                DEFAULT_FAVORITES.contains(&short)
            }
        }
    }

    pub fn toggle_favorite(&mut self, b: &Branch, cx: &mut Context<Self>) {
        let on = !self.is_favorite(b);
        let mut list = self
            .favorites
            .clone()
            .unwrap_or_else(|| self.branches.iter().filter(|x| self.is_favorite(x)).map(|x| x.name.clone()).collect());
        list.retain(|n| *n != b.name);
        if on {
            list.push(b.name.clone());
        }
        if let Some(root) = self.key.as_deref() {
            let file = super::keyed_file(&self.backend, root, "branch-favorites");
            let saved = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&file, serde_json::to_vec(&list).unwrap_or_default()));
            if let Err(e) = saved {
                tracing::warn!("branch favorites {}: {e}", file.display());
            }
        }
        self.favorites = Some(list);
        cx.notify();
    }

    /// Fast-forwards the local branch to its upstream (one fetch); a diverged branch is left as it is.
    pub fn update_branch(&mut self, name: String, cx: &mut Context<Self>) {
        if self.branch_name() == Some(name.as_str()) {
            return self.update_current(cx);
        }
        self.update_branches(vec![name], cx);
    }

    /// Update Project: the options dialog, or an update with the configured method when the setting hides it.
    pub fn update_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.backend.call(cx, |host, w| async move {
            Ok(crate::backend::effective_settings(&host, &w).vcs.confirmation.show_update_options)
        });
        let workspace = self.workspace.clone();
        cx.spawn_in(window, async move |this, cx| {
            if shown.await.unwrap_or(true) {
                this.update_in(cx, |_, window, cx| {
                    workspace.update(cx, |w, cx| w.sync_dialog().update(cx, |d, cx| d.open_update(window, cx))).ok();
                })
                .ok();
            } else {
                this.update(cx, |this, cx| this.update_current(cx)).ok();
            }
        })
        .detach();
    }

    /// The checked out branch is pulled with the configured update method, as the web does.
    fn update_current(&mut self, cx: &mut Context<Self>) {
        let method = self.backend.call(cx, |host, w| async move {
            Ok(crate::backend::effective_settings(&host, &w).vcs.git.update_method == "rebase")
        });
        cx.spawn(async move |this, cx| {
            let rebase = method.await.unwrap_or(false);
            this.update(cx, |this, cx| this.pull_with(rebase, cx)).ok();
        })
        .detach();
    }

    /// Fast-forwards the local branches to their upstreams, each remote fetched once, and says what became of each.
    pub fn update_branches(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        self.after_saving(move |this, cx| this.run_update_branches(names, cx), cx);
    }

    fn run_update_branches(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        if self.busy.is_some() || names.is_empty() {
            return;
        }
        let label = if names.len() == 1 { "Updating the branch\u{2026}" } else { "Updating the branches\u{2026}" };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let sink = Channel::new(|_: String| {});
            vcs::vcs_update_branches(&host, &w, None, RequestId::next(), names, sink, None).await
        });
        self.exec(label, task, cx, move |this, results, cx| {
            let (mut done, mut failed) = (Vec::new(), Vec::new());
            for r in results {
                let say = |text: &str| crate::locale::message(text, "name", &r.branch);
                match r.status {
                    BranchUpdateStatus::Updated => done.push(say("Updated {name}")),
                    BranchUpdateStatus::UpToDate => done.push(say("{name} is up to date")),
                    BranchUpdateStatus::NotFastForward => {
                        failed.push(say("{name} has diverged from its upstream and was left as it is."))
                    }
                    BranchUpdateStatus::NoUpstream => failed.push(say("{name} has no upstream.")),
                    BranchUpdateStatus::Failed => {
                        failed.push(r.message.clone().unwrap_or_else(|| say("Updating {name} failed")))
                    }
                }
            }
            if !done.is_empty() {
                this.done(done.join("\n"), cx);
            }
            if !failed.is_empty() {
                this.fail(failed.join("\n"), cx);
            }
        });
    }

    /// Compare with Current: the log of what `name` has that the current branch lacks, and the other way round.
    pub fn compare_with(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.branch_name().map(str::to_owned) else { return };
        self.compare_branches(name, current, window, cx);
    }

    /// The log of what `other` has that `base` lacks, and the other way round.
    pub fn compare_branches(&mut self, other: String, base: String, window: &mut Window, cx: &mut Context<Self>) {
        self.update_info = None;
        self.compare = Some((other, base));
        self.compare_side(true, cx);
        let workspace = self.workspace.clone();
        window.defer(cx, move |_, cx| {
            workspace.update(cx, |w, cx| w.show_tool(crate::workspace::ToolId::Git, cx)).ok();
        });
    }

    /// The commits the upstream of the current branch has (`incoming`) or lacks, in the log.
    pub fn show_sync(&mut self, incoming: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(upstream) = self.info.as_ref().and_then(|i| i.upstream.clone()) else { return };
        self.compare_with(upstream, window, cx);
        self.compare_side(incoming, cx);
    }

    /// The entries at the top of the branch popup; New Worktree has no host operation.
    pub fn popup_action(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        match id {
            "git-act-update" => self.update_project(window, cx),
            "git-act-push" => {
                window.defer(cx, move |window, cx| {
                    workspace.update(cx, |w, cx| w.sync_dialog().update(cx, |d, cx| d.open_push(window, cx))).ok();
                });
            }
            "git-act-commit" => {
                window.defer(cx, move |_, cx| {
                    workspace.update(cx, |w, cx| w.show_tool(crate::workspace::ToolId::Commit, cx)).ok();
                });
            }
            "git-act-sync" => self.show_sync(true, window, cx),
            "git-act-new" => self.ask_new_branch(None, window, cx),
            "git-act-rev" => self.ask_checkout_revision(window, cx),
            "git-act-submodules" => self.update_submodules(cx),
            _ => {}
        }
    }

    /// `incoming`: in the other branch, not in the current one.
    pub fn compare_side(&mut self, incoming: bool, cx: &mut Context<Self>) {
        let Some((other, current)) = self.compare.clone() else { return };
        let range = if incoming { format!("{current}..{other}") } else { format!("{other}..{current}") };
        let mut filter = self.filter.clone();
        filter.range = Some(range);
        if !std::mem::take(&mut filter.text).is_empty() {
            cx.emit(GitEvent::TextFilterCleared);
        }
        self.set_filter(filter, cx);
    }

    /// Show Branch Diff: the files that differ between the two branches, as a diff tab that steps through them.
    pub fn show_branch_diff(&mut self, cx: &mut Context<Self>) {
        if let Some((other, current)) = self.compare.clone() {
            self.show_file_differences(other, current, cx);
        }
    }

    /// The files that differ from `other` to `current`, without the comparison of their commits.
    pub fn show_file_differences(&mut self, other: String, current: String, cx: &mut Context<Self>) {
        let Some(root) = self.key.clone() else { return };
        let (from, to) = (other.clone(), current.clone());
        let task = self
            .backend
            .call(cx, move |host, w| async move { vcs::vcs_diff_revisions(&host, &w, None, from, to).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(files) if files.is_empty() => this.done(
                    crate::locale::messages(
                        "No differences between {other} and {current}",
                        &[("other", &other), ("current", &current)],
                    ),
                    cx,
                ),
                Ok(files) => {
                    let chain = files
                        .into_iter()
                        .map(|f| ChainFile { path: root.join(&f.path), old: f.old_path.map(|o| root.join(o)) })
                        .collect();
                    let workspace = this.workspace.clone();
                    cx.defer(move |cx| {
                        workspace.update(cx, |w, cx| w.open_revs_diff(chain, 0, other, current, cx)).ok();
                    });
                }
                Err(e) => this.output = e.message,
            })
            .ok();
        })
        .detach();
    }

    pub fn end_compare(&mut self, cx: &mut Context<Self>) {
        self.compare = None;
        let mut filter = self.filter.clone();
        filter.range = None;
        self.set_filter(filter, cx);
    }

    pub fn branch_action(&mut self, b: Branch, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if id >= PLUGIN {
            if let Some(entry) = ui::git_menu(ui::GIT_BRANCH, &self.backend, cx).get(id - PLUGIN) {
                self.run_plugin_entry(entry, Some(&b), window, cx);
            }
            return;
        }
        match id {
            CHECKOUT => self.checkout(b.name, cx),
            NEW_FROM => self.ask_new_branch(Some(b.name), window, cx),
            NEW_WORKTREE => self.new_worktree(b, window, cx),
            REBASE => self.confirm_rebase_onto(b.name, window, cx),
            MERGE => self.merge_branch(b.name, cx),
            RENAME => self.ask_rename_branch(b.name, window, cx),
            DELETE => self.confirm_delete_branch(b.name, window, cx),
            UPDATE => self.update_branch(b.name, cx),
            COMPARE => self.compare_with(b.name, window, cx),
            COPY_NAME => cx.write_to_clipboard(ClipboardItem::new_string(b.name)),
            FAVORITE => self.toggle_favorite(&b, cx),
            PUSH => {
                let workspace = self.workspace.clone();
                window.defer(cx, move |window, cx| {
                    workspace.update(cx, |w, cx| w.sync_dialog().update(cx, |d, cx| d.open_push(window, cx))).ok();
                });
            }
            _ => {}
        }
    }
}
