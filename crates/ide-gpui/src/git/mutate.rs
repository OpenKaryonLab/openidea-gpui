//! Operations on commits and branches from the log and the branch popup. Every destructive one asks first.

use super::{Git, blocked};
use crate::prompt::{Choice, Prompt};
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops::Channel;
use ide_host::ops::doc;
use ide_host::ops::vcs::commands::{self as vcs, GitOperation};
use ide_vcs::{ConflictSide, MergeOutcome, ResetMode};
use std::path::PathBuf;

impl Git {
    pub fn ask(&self, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    /// Delete... of the change menu: asks, then moves the files to the Trash.
    pub fn confirm_delete(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let title = match paths.as_slice() {
            [one] => crate::locale::message(
                "Delete '{name}'?",
                "name",
                &one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            ),
            many => crate::locale::message("Delete {count} items?", "count", &many.len().to_string()),
        };
        let git = cx.entity();
        let prompt = Prompt {
            title,
            body: "Items are moved to the Trash.".into(),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, window, cx| {
                    git.update(cx, |g, cx| g.delete_files(paths, false, window, cx))
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    fn delete_files(&mut self, paths: Vec<PathBuf>, permanently: bool, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let (mut gone, mut failures) = (Vec::new(), Vec::new());
            for path in paths {
                match ide_host::ops::fs::fs_delete(&host, &w, path.clone(), Some(permanently)).await {
                    Ok(()) => gone.push(path),
                    Err(e) => failures.push((path, e)),
                }
            }
            Ok((gone, failures))
        });
        let (window, git) = (window.window_handle(), cx.entity());
        self.exec("Deleting\u{2026}", task, cx, move |this, (gone, failures), cx| {
            let (refused, failures): (Vec<_>, Vec<_>) =
                failures.into_iter().partition(|(_, e)| crate::tree::no_trash(e));
            for (_, e) in failures {
                this.fail(e.message, cx);
            }
            cx.defer(move |cx| {
                window
                    .update(cx, |_, window, cx| {
                        git.update(cx, |g, cx| {
                            g.deleted(gone, window, cx);
                            let Some((_, e)) = refused.first() else { return };
                            let reason = e.message.clone();
                            let paths = refused.into_iter().map(|(path, _)| path).collect();
                            let git = cx.entity();
                            let prompt =
                                crate::tree::delete_permanently_prompt(paths, &reason, move |paths, window, cx| {
                                    git.update(cx, |g, cx| g.delete_files(paths, true, window, cx))
                                });
                            g.ask(prompt, window, cx);
                        })
                    })
                    .ok();
            });
        });
    }

    /// Abort Merge: back to the state before the merge started.
    pub fn abort_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let prompt = Prompt {
            title: "Abort the merge?".into(),
            body: "The branch goes back to where it was before the merge and the changes of the working tree are discarded.\nUnsaved edits stay in their editors."
                .into(),
            input: None,
            choices: vec![
                Choice::new("Abort Merge", move |_, _, cx| {
                    git.update(cx, |g, cx| {
                        let op = GitOperation::Abort { expected: None, expected_rebase: None };
                        g.run_operation("Aborting the merge\u{2026}", op, "Merge aborted".into(), cx)
                    })
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// Asks for git's prepared message once per merge and offers it to the Commit window.
    pub(super) fn sync_merge(&mut self, cx: &mut Context<Self>) {
        if !self.merging() {
            self.merge_seen = false;
            return;
        }
        if std::mem::replace(&mut self.merge_seen, true) {
            return;
        }
        let (tx, mut messages) = futures::channel::mpsc::unbounded();
        let task = self.backend.call(cx, move |host, w| async move {
            use futures::StreamExt as _;
            let id = RequestId::next();
            let out = Channel::new(move |m: ide_vcs::CommitMessages| {
                tx.unbounded_send(m).ok();
            });
            let watch = vcs::vcs_watch_commit_messages(&host, &w, None, id, out);
            futures::pin_mut!(watch);
            let first = messages.next();
            futures::pin_mut!(first);
            match futures::future::select(watch, first).await {
                futures::future::Either::Right((message, watch)) => {
                    host.cancel_request(id);
                    watch.await.ok();
                    Ok(message.and_then(|m| m.prepared))
                }
                futures::future::Either::Left(..) => Ok(None),
            }
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Some(text)) = task.await {
                this.update(cx, |_, cx| cx.emit(super::GitEvent::MergeMessage(text))).ok();
            }
        })
        .detach();
    }

    fn operation(&mut self, label: &str, op: GitOperation, notice: String, cx: &mut Context<Self>) {
        let label = label.to_owned();
        self.after_saving(move |this, cx| this.run_operation(&label, op, notice, cx), cx);
    }

    fn run_operation(&mut self, label: &str, op: GitOperation, notice: String, cx: &mut Context<Self>) {
        self.run_listing(label, op, notice, None, cx);
    }

    /// Runs `op`; with `list` and Create changelists automatically on, an operation that stops on conflicts puts the changes it left into that list.
    fn run_listing(
        &mut self,
        label: &str,
        op: GitOperation,
        notice: String,
        list: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let list = list.filter(|_| self.backend.effective().vcs.create_changelists_automatically);
        let listing = list.is_some();
        let key = self.key.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let paths =
                |status: Vec<ide_vcs::FileStatus>| status.into_iter().map(|c| (c.rel_path, c.staged, c.unstaged));
            let before = match listing {
                true => ide_host::ops::vcs::vcs_status(&host, &w)
                    .await
                    .ok()
                    .map(|s| s.into_iter().map(|c| c.rel_path).collect::<Vec<_>>()),
                false => None,
            };
            let sink = Channel::new(|_: String| {});
            let done = vcs::vcs_operation(&host, &w, None, RequestId::next(), op, sink).await.map(|_| ());
            let mut new = Vec::new();
            // a failed read here must not replace the operation's own error: no list then
            if let (Some(before), true) = (&before, done.is_err())
                && let (Ok(info), Ok(status)) =
                    (vcs::vcs_branch_info(&host, &w, None).await, ide_host::ops::vcs::vcs_status(&host, &w).await)
                && super::stopped_operation(Some(&info))
            {
                let now = paths(status);
                // shortcut: paths are relative to their repository, as in the changelist model, so equal
                // paths in two repositories of one project count as one; upgrade with per-root lists
                let fresh: Vec<_> = now.filter(|(rel, ..)| !before.contains(rel)).collect();
                let conflicted = |k: &Option<ide_vcs::ChangeKind>| *k == Some(ide_vcs::ChangeKind::Conflicted);
                if fresh.iter().any(|(_, s, u)| conflicted(s) || conflicted(u)) {
                    new = fresh.into_iter().map(|(rel, ..)| rel).collect();
                }
            }
            Ok((done, new))
        });
        let task = cx.spawn(async move |this, cx| {
            let (done, new) = task.await?;
            if let (Some(name), false) = (list, new.is_empty()) {
                this.update(cx, |this, cx| {
                    if this.key == key {
                        this.list_paths(&name, &new, cx);
                    }
                })
                .ok();
            }
            done
        });
        self.exec(label, task, cx, move |this, (), cx| this.done(notice, cx));
    }

    /// The ids newest first, as the log shows them; one that is not in the log keeps its place at the end.
    fn ordered(&mut self, ids: Vec<String>, cx: &mut Context<Self>) -> Option<Vec<String>> {
        let at = |id: &String| self.log.iter().position(|c| &c.id == id).unwrap_or(usize::MAX);
        let mut ids = ids;
        ids.sort_by_key(at);
        if self.log.iter().any(|c| c.parents.len() > 1 && ids.contains(&c.id)) {
            self.fail("Merge commits require a mainline parent".into(), cx);
            return None;
        }
        Some(ids)
    }

    pub fn cherry_pick(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(mut commits) = self.ordered(ids, cx) else { return };
        commits.reverse();
        let name = self.list_name(&commits, "Cherry-pick");
        let op = GitOperation::CherryPick { commits, record_origin: false, record_origin_for: Vec::new() };
        self.listing("Cherry-picking\u{2026}", op, "Cherry-picked".into(), name, cx);
    }

    pub fn revert_commits(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if self.shows_svn() {
            return self.svn_reverse_merge(ids, cx);
        }
        let Some(commits) = self.ordered(ids, cx) else { return };
        let name = self.list_name(&commits, "Revert");
        self.listing("Reverting\u{2026}", GitOperation::Revert { commits }, "Reverted".into(), name, cx);
    }

    /// The subject of the one commit picked or reverted; the operation's name for several, which one stops is not known here.
    fn list_name(&self, commits: &[String], operation: &str) -> String {
        match commits {
            [id] => self.log.iter().find(|c| &c.id == id).map(|c| c.summary.trim()).filter(|s| !s.is_empty()),
            _ => None,
        }
        .unwrap_or(operation)
        .to_owned()
    }

    fn listing(&mut self, label: &str, op: GitOperation, notice: String, list: String, cx: &mut Context<Self>) {
        let label = label.to_owned();
        self.after_saving(move |this, cx| this.run_listing(&label, op, notice, Some(list), cx), cx);
    }

    pub fn confirm_reset(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let short = id.chars().take(8).collect::<String>();
        let choice = |label: &'static str, mode: ResetMode, id: &str, git: &Entity<Git>| {
            let (id, git) = (id.to_owned(), git.clone());
            Choice::new(label, move |_, _, cx| {
                git.update(cx, |g, cx| {
                    g.operation("Resetting\u{2026}", GitOperation::Reset { commit: id, mode }, "Reset done".into(), cx)
                })
            })
        };
        let prompt = Prompt {
            title: crate::locale::message("Reset the current branch to {commit}?", "commit", &short),
            body: "Hard drops the commits after it and every uncommitted change; this cannot be undone. \
                   Mixed keeps the files and unstages them, Soft keeps them staged."
                .into(),
            input: None,
            choices: vec![
                choice("Soft", ResetMode::Soft, &id, &git),
                choice("Mixed", ResetMode::Mixed, &id, &git),
                choice("Hard", ResetMode::Hard, &id, &git).danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn confirm_rebase_onto(&mut self, onto: String, window: &mut Window, cx: &mut Context<Self>) {
        let head = self.branch_name().unwrap_or("HEAD").to_owned();
        let git = cx.entity();
        let target = onto.clone();
        let prompt = Prompt {
            title: crate::locale::messages("Rebase {branch} onto {target}?", &[("branch", &head), ("target", &onto)]),
            body: "The commits of the current branch are replayed on top of the target and get new ids.".into(),
            input: None,
            choices: vec![
                Choice::new("Rebase", move |_, _, cx| {
                    git.update(cx, |g, cx| g.rebase_onto(target, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    fn rebase_onto(&mut self, onto: String, cx: &mut Context<Self>) {
        self.after_saving(move |this, cx| this.run_rebase_onto(onto, cx), cx);
    }

    fn run_rebase_onto(&mut self, onto: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_rebase(&host, &w, None, onto, None).await });
        self.exec("Rebasing\u{2026}", task, cx, |this, (), cx| this.done("Rebased".into(), cx));
    }

    pub fn ask_new_branch(&mut self, start: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_new_branch_named(start, String::new(), window, cx);
    }

    /// [`Self::ask_new_branch`] with `name` in the field.
    pub fn ask_new_branch_named(
        &mut self,
        start: Option<String>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = cx.entity();
        let prompt = Prompt {
            title: start
                .as_ref()
                .map_or_else(|| "New branch".into(), |s| crate::locale::message("New branch from {start}", "start", s)),
            body: "Name of the new branch; it is checked out.".into(),
            input: Some(name),
            choices: vec![
                Choice::new("Create", move |name, _, cx| {
                    let name = name.unwrap_or_default();
                    git.update(cx, |g, cx| g.create_branch_from(name, start, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn ask_checkout_revision(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let prompt = Prompt {
            title: "Checkout Tag or Revision".into(),
            body: "A tag, a branch or a commit; HEAD is detached.".into(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Checkout", move |rev, _, cx| {
                    git.update(cx, |g, cx| g.checkout_revision(rev.unwrap_or_default(), cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn checkout_revision(&mut self, revision: String, cx: &mut Context<Self>) {
        let revision = revision.trim().to_owned();
        if self.busy.is_some() || revision.is_empty() {
            return;
        }
        self.after_saving(move |this, cx| this.run_checkout_revision(revision, cx), cx);
    }

    fn run_checkout_revision(&mut self, revision: String, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !vcs::vcs_has_commit(&host, &w, None, revision.clone()).await? {
                return Ok(None);
            }
            vcs::vcs_checkout(&host, &w, None, format!("{revision}^{{commit}}"), false, None, None).await.map(Some)
        });
        self.exec("Checking out\u{2026}", task, cx, |this, outcome, cx| {
            let text = outcome.as_ref().map_or_else(|| "Revision was not found.".to_owned(), blocked);
            if !text.is_empty() {
                this.fail(text, cx);
            }
        });
    }

    pub fn create_branch_from(&mut self, name: String, start: Option<String>, cx: &mut Context<Self>) {
        self.before_checkout(move |this, cx| this.run_create_branch_from(name, start, cx), cx);
    }

    fn run_create_branch_from(&mut self, name: String, start: Option<String>, cx: &mut Context<Self>) {
        let name = name.trim().to_owned();
        if self.busy.is_some() || name.is_empty() {
            return;
        }
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_create_branch(&host, &w, None, name, start, true, None, None, None, None).await
        });
        self.exec("Creating the branch\u{2026}", task, cx, |this, made, cx| {
            let text = blocked(&made.checkout);
            if !text.is_empty() {
                this.fail(text, cx);
            }
        });
    }

    pub fn merge_branch(&mut self, branch: String, cx: &mut Context<Self>) {
        self.after_saving(move |this, cx| this.run_merge_branch(branch, cx), cx);
    }

    fn run_merge_branch(&mut self, branch: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let name = branch.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_merge(&host, &w, None, branch, None, false).await });
        self.exec("Merging\u{2026}", task, cx, move |this, outcome, cx| match outcome {
            MergeOutcome::Done | MergeOutcome::ReadyToCommit | MergeOutcome::Squashed => {
                this.done(crate::locale::message("Merged {name}", "name", &name), cx)
            }
            MergeOutcome::AlreadyUpToDate => this.done("Already up to date".into(), cx),
            MergeOutcome::Conflicts => this.fail(
                crate::locale::message(
                    "Merging {name} left conflicts. Resolve them in the Conflicts window.",
                    "name",
                    &name,
                ),
                cx,
            ),
            MergeOutcome::LocalChanges { files } => this.fail(
                crate::locale::message(
                    "Merge blocked: local changes would be overwritten. Nothing was changed.\n{files}",
                    "files",
                    &files.join("\n"),
                ),
                cx,
            ),
        });
    }

    pub fn ask_rename_branch(&mut self, from: String, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let old = from.clone();
        let prompt = Prompt {
            title: crate::locale::message("Rename {branch}", "branch", &from),
            body: "New name of the branch.".into(),
            input: Some(from),
            choices: vec![
                Choice::new("Rename", move |name, _, cx| {
                    let to = name.unwrap_or_default().trim().to_owned();
                    git.update(cx, |g, cx| g.rename_branch(old, to, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    fn rename_branch(&mut self, from: String, to: String, cx: &mut Context<Self>) {
        if self.busy.is_some() || to.is_empty() || to == from {
            return;
        }
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_rename_branch(&host, &w, None, from, to, false).await
        });
        self.exec("Renaming\u{2026}", task, cx, |_, (), _| {});
    }

    pub fn confirm_delete_branch(&mut self, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let name = branch.clone();
        let prompt = Prompt {
            title: crate::locale::message("Delete branch {branch}?", "branch", &branch),
            body: "Commits only on this branch stay reachable through the reflog for a while.".into(),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| git.update(cx, |g, cx| g.delete_branch(name, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// Deletes the local `branches` after asking once; one that cannot be deleted does not stop the others.
    pub fn confirm_delete_branches(&mut self, branches: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let [one] = branches.as_slice() {
            return self.confirm_delete_branch(one.clone(), window, cx);
        }
        let git = cx.entity();
        let hint = crate::locale::text("Commits only on these branches stay reachable through the reflog for a while.");
        let prompt = Prompt {
            title: crate::locale::message("Delete {count} branches?", "count", &branches.len().to_string()),
            body: format!("{}\n\n{hint}", branches.join("\n")),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| git.update(cx, |g, cx| g.delete_branches(branches, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    fn delete_branches(&mut self, branches: Vec<String>, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let (mut deleted, mut failed) = (0usize, Vec::new());
            for branch in branches {
                match vcs::vcs_delete_branch(&host, &w, None, branch).await {
                    Ok(_) => deleted += 1,
                    Err(e) => failed.push(e.message),
                }
            }
            Ok((deleted, failed))
        });
        self.exec("Deleting the branches\u{2026}", task, cx, |this, (deleted, failed), cx| {
            if deleted > 0 {
                this.done(crate::locale::message("Branches deleted: {count}", "count", &deleted.to_string()), cx);
            }
            if !failed.is_empty() {
                this.fail(failed.join("\n"), cx);
            }
        });
    }

    fn delete_branch(&mut self, branch: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_delete_branch(&host, &w, None, branch).await });
        self.exec("Deleting the branch\u{2026}", task, cx, |this, _, cx| this.done("Branch deleted".into(), cx));
    }

    pub fn accept_side(&mut self, paths: Vec<PathBuf>, side: ConflictSide, cx: &mut Context<Self>) {
        self.after_saving(move |this, cx| this.run_accept_side(paths, side, cx), cx);
    }

    fn run_accept_side(&mut self, paths: Vec<PathBuf>, side: ConflictSide, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let resolved = paths.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_accept_conflict_side(&host, &w, paths, side).await
        });
        self.exec("Resolving\u{2026}", task, cx, move |this, (), _| this.mark_resolved(&resolved));
    }

    /// Takes `paths` out of the conflicted files at once; the refresh behind it reads the whole repository, which can
    /// take a while, and corrects their kind.
    fn mark_resolved(&mut self, paths: &[PathBuf]) {
        let conflicted = Some(ide_vcs::ChangeKind::Conflicted);
        for c in self.changes.iter_mut().filter(|c| paths.contains(&c.path.0)) {
            if c.staged == conflicted || c.unstaged == conflicted {
                (c.staged, c.unstaged) = (Some(ide_vcs::ChangeKind::Modified), None);
            }
        }
        self.revision += 1;
    }

    /// Writes the merged text of `path` through the host's document, so its encoding, BOM and line endings stay and
    /// an open tab shows the result; then marks the file resolved.
    pub fn apply_merge(&mut self, path: PathBuf, text: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let (events, resolved) = (self.backend.clone(), path.clone());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let info = doc::doc_open(&host, &w, path.clone()).await?;
            let written = write_document(&host, &w, &info, text, &events).await;
            doc::doc_close(&host, &w, info.id).await?;
            written?;
            vcs::vcs_mark_resolved(&host, &w, vec![path]).await
        });
        self.exec("Applying the merge\u{2026}", task, cx, move |this, (), _| this.mark_resolved(&[resolved]));
    }
}

async fn write_document(
    host: &ide_host::Host,
    window: &str,
    info: &ide_workspace::DocumentInfo,
    text: String,
    events: &crate::backend::Backend,
) -> ide_core::IdeResult<()> {
    let insert = text.replace("\r\n", "\n");
    let changes = ide_core::ChangeSet {
        changes: vec![ide_core::TextChange { from: 0, to: info.text.encode_utf16().count() as u32, insert }],
    };
    let (doc, base, edited) = (info.id, info.version, changes.clone());
    let version = if host.remote_link().is_some() {
        doc::doc_edit(host, window, doc, base, edited).await?
    } else {
        // The user resolves this file on purpose: a library lock (not a file permission) gives way.
        let documents = host.project(window)?.documents.clone();
        host.blocking(move || documents.edit_library(doc, base, edited)).await?
    };
    // A plain edit raises no event: tell the tabs that show the file, before a save that may fail.
    events.emit(ide_core::IdeEvent::DocPatched {
        doc: info.id,
        base_version: info.version,
        version,
        changes: changes.changes,
        workspace_edit: false,
    });
    doc::doc_save(host, window, info.id).await
}
