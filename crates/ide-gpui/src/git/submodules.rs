//! Submodules (`changeModules.ts`): each submodule is a repository of its own next to the project's. A commit goes
//! to the repository that owns each file (a submodule before the parent, so the parent can take its new pointer);
//! the parent shows a moved submodule as a change of its own (the pointer); Update Project brings detached
//! submodules to the commit the parent records, and initializes the ones never checked out.

use super::Git;
use gpui_kit::*;
use ide_core::{IdeResult, RequestId};
use ide_host::ops::Channel;
use ide_host::ops::vcs::commands::{self as vcs, RemoteOp};
use ide_vcs::SubmoduleRollbackSource;
use std::path::{Path, PathBuf};

/// The repository that owns `path`: the deepest root above it. A root itself belongs to the repository around it,
/// where it is the submodule's pointer.
pub fn owner_of<'a>(roots: &'a [PathBuf], path: &Path) -> Option<&'a PathBuf> {
    roots.iter().filter(|r| path.starts_with(r) && path != r.as_path()).max_by_key(|r| r.components().count())
}

/// `files` by the repository that owns them, the deepest repositories first.
pub fn by_repository(roots: &[PathBuf], files: &[PathBuf]) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for f in files {
        let Some(root) = owner_of(roots, f) else { continue };
        match groups.iter_mut().find(|(r, _)| r == root) {
            Some((_, list)) => list.push(f.clone()),
            None => groups.push((root.clone(), vec![f.clone()])),
        }
    }
    groups.sort_by_key(|(r, _)| std::cmp::Reverse(r.components().count()));
    groups
}

/// What the Project view shows beside a repository root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RootBranch {
    pub branch: String,
    pub outgoing: u32,
    pub incoming: u32,
    /// Changed files of the repository, when the settings ask for the details.
    pub changed: usize,
}

impl Git {
    /// Reads the branches for the Project view: nothing with one Git repository or with the setting off.
    pub(super) fn load_root_branches(&mut self, cx: &mut Context<Self>) {
        let settings = self.backend.effective().vcs.git;
        let git: Vec<(PathBuf, Option<String>)> = self
            .roots
            .iter()
            .filter(|r| r.kind == ide_vcs::VcsKind::Git)
            .map(|r| (r.root.0.clone(), r.head.clone()))
            .collect();
        self.root_branches_run += 1;
        let run = self.root_branches_run;
        if !settings.show_branch_in_project_view || git.len() < 2 {
            return self.set_root_branches(Default::default(), cx);
        }
        let paths = self.root_paths();
        let changes = self.changes.iter().map(|c| c.path.0.clone()).collect::<Vec<_>>();
        let mut found: std::collections::HashMap<PathBuf, RootBranch> = git
            .into_iter()
            .filter_map(|(root, head)| Some((root, RootBranch { branch: head?, ..Default::default() })))
            .collect();
        if !settings.show_sync_details_in_project_view {
            return self.set_root_branches(found, cx);
        }
        let ask: Vec<PathBuf> = found.keys().cloned().collect();
        let task = self.backend.call(cx, move |host, w| async move {
            let mut infos = Vec::new();
            for root in ask {
                if let Ok(info) = vcs::vcs_branch_info(&host, &w, Some(root.clone())).await {
                    infos.push((root, info.outgoing.map_or(info.ahead, |o| o.count), info.behind));
                }
            }
            Ok(infos)
        });
        cx.spawn(async move |this, cx| {
            let infos = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                // A later read, or the setting turned off meanwhile, has the last word.
                if this.root_branches_run != run {
                    return;
                }
                for (root, outgoing, incoming) in infos {
                    if let Some(b) = found.get_mut(&root) {
                        (b.outgoing, b.incoming) = (outgoing, incoming);
                        b.changed = changes.iter().filter(|c| owner_of(&paths, c) == Some(&root)).count();
                    }
                }
                this.set_root_branches(found, cx);
            })
            .ok();
        })
        .detach();
    }

    fn set_root_branches(&mut self, found: std::collections::HashMap<PathBuf, RootBranch>, cx: &mut Context<Self>) {
        if self.root_branches != found {
            self.root_branches = found;
            cx.notify();
        }
    }

    /// Loads the repositories after a refresh, apart from it, so the status never waits for them.
    pub(super) fn load_roots(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { vcs::vcs_roots(&host, &w).await });
        cx.spawn(async move |this, cx| {
            if let Ok(roots) = task.await {
                this.update(cx, |this, cx| {
                    this.roots = roots;
                    this.load_root_branches(cx);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The roots of the repositories, the primary first.
    pub fn root_paths(&self) -> Vec<PathBuf> {
        self.roots.iter().map(|r| r.root.0.clone()).collect()
    }

    /// The repositories inside the primary one (submodules and nested repositories).
    pub fn submodule_roots(&self) -> Vec<PathBuf> {
        let roots = self.root_paths();
        let Some(primary) = roots.first() else { return Vec::new() };
        roots.iter().skip(1).filter(|r| r.starts_with(primary)).cloned().collect()
    }

    pub fn is_submodule(&self, path: &Path) -> bool {
        self.submodule_roots().iter().any(|r| r == path)
    }

    /// Where a change lives when it is not in the primary repository: the project-relative folder of its repository.
    pub fn repository_of(&self, path: &Path) -> Option<String> {
        let roots = self.root_paths();
        let owner = owner_of(&roots, path)?;
        let primary = roots.first()?;
        (owner != primary).then(|| {
            let base = self.key.as_deref().unwrap_or(primary);
            owner.strip_prefix(base).unwrap_or(owner).display().to_string()
        })
    }

    /// The names of the repositories at `roots` as the lists show them, for a message.
    pub fn repository_names(&self, roots: &[PathBuf]) -> String {
        let labels = self.repository_labels();
        let named = self.roots.iter().zip(labels).filter(|(r, _)| roots.contains(&r.root.0));
        named.map(|(_, (name, _))| name).collect::<Vec<_>>().join(", ")
    }

    /// The label of a repository in the lists: its folder, and the branch or the commit it is on.
    pub fn repository_labels(&self) -> Vec<(String, String)> {
        let base = self.key.clone().unwrap_or_default();
        self.roots
            .iter()
            .map(|r| {
                let path = r.root.0.as_path();
                let name = match path.strip_prefix(&base) {
                    Ok(rel) if !rel.as_os_str().is_empty() => rel.display().to_string(),
                    _ => path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                };
                let head = match (&r.head, &r.head_commit) {
                    (Some(branch), _) => branch.clone(),
                    (None, Some(commit)) => commit.chars().take(8).collect(),
                    (None, None) => "no commits".into(),
                };
                (name, head)
            })
            .collect()
    }

    /// Submodules the primary repository records but never checked out.
    pub fn uninitialized_submodules(&self) -> Vec<String> {
        self.roots.first().map(|r| r.uninitialized_submodules.clone()).unwrap_or_default()
    }

    /// After a pull: reads the repositories again, as the pull may have added or moved submodules, then updates
    /// the ones that are detached or not checked out yet.
    pub(super) fn update_submodules_after_pull(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { vcs::vcs_roots(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let roots = task.await;
            this.update(cx, |this, cx| match roots {
                Ok(roots) => {
                    this.roots = roots;
                    let detached = this.roots.iter().any(|r| r.head.is_none() && this.is_submodule(&r.root.0));
                    if detached || !this.uninitialized_submodules().is_empty() {
                        this.update_submodules(cx);
                    }
                }
                Err(e) => this.fail(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Update Submodules: initializes the missing ones and brings each detached one to the commit its parent records.
    pub fn update_submodules(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let roots = self.root_paths();
        let detached: Vec<PathBuf> = self
            .roots
            .iter()
            .filter(|r| r.head.is_none() && self.is_submodule(&r.root.0))
            .map(|r| r.root.0.clone())
            .collect();
        let init = !self.uninitialized_submodules().is_empty();
        if detached.is_empty() && !init {
            return self.done("Submodules are up to date".into(), cx);
        }
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { update(&host, &w, roots, detached, init).await });
        self.exec("Updating submodules\u{2026}", task, cx, |this, count, cx| {
            this.done(format!("Updated {count} {}", if count == 1 { "submodule" } else { "submodules" }), cx)
        });
    }

    /// Rollback of submodule pointers: each submodule back to the commit its parent's HEAD records.
    pub(super) fn rollback_pointers(&mut self, pointers: Vec<PathBuf>, others: Vec<PathBuf>, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !pointers.is_empty() {
                vcs::vcs_rollback_submodules(&host, &w, pointers, SubmoduleRollbackSource::Head, true).await?;
            }
            if !others.is_empty() {
                vcs::vcs_discard(&host, &w, others).await?;
            }
            Ok(())
        });
        self.exec("Reverting\u{2026}", task, cx, |_, (), _| {});
    }
}

/// Initializes the missing submodules, then updates `detached` parent first; the number of submodules touched.
async fn update(
    host: &ide_host::Host,
    w: &str,
    roots: Vec<PathBuf>,
    mut detached: Vec<PathBuf>,
    init: bool,
) -> IdeResult<usize> {
    let sink = || Channel::new(|_: String| {});
    let mut count = 0;
    if init {
        vcs::vcs_remote(host, w, None, RequestId::next(), RemoteOp::InitSubmodules, sink(), None).await?;
        count += 1;
    }
    detached.sort_by_key(|r| r.components().count());
    for root in detached {
        let Some(parent) = owner_of(&roots, &root).cloned() else { continue };
        let op = RemoteOp::UpdateSubmodule { parent };
        vcs::vcs_remote(host, w, Some(root), RequestId::next(), op, sink(), None).await?;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::{by_repository, owner_of};
    use std::path::PathBuf;

    #[test]
    fn files_go_to_the_repository_that_owns_them() {
        let roots: Vec<PathBuf> = ["/p", "/p/lib", "/p/lib/deep"].map(PathBuf::from).to_vec();
        assert_eq!(owner_of(&roots, "/p/a.txt".as_ref()), Some(&roots[0]));
        assert_eq!(owner_of(&roots, "/p/lib".as_ref()), Some(&roots[0]), "the pointer is the parent's");
        assert_eq!(owner_of(&roots, "/p/lib/x.txt".as_ref()), Some(&roots[1]));
        assert_eq!(owner_of(&roots, "/other/x".as_ref()), None);
        let files: Vec<PathBuf> = ["/p/a.txt", "/p/lib", "/p/lib/x.txt", "/p/lib/deep/y"].map(PathBuf::from).to_vec();
        let groups = by_repository(&roots, &files);
        let order: Vec<_> = groups.iter().map(|(r, f)| (r.to_str().unwrap(), f.len())).collect();
        assert_eq!(order, [("/p/lib/deep", 1), ("/p/lib", 1), ("/p", 2)]);
    }
}
