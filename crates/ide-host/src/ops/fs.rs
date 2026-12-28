use super::Channel;
use crate::{Host, Project};
use ide_command::command;
use ide_core::{IdeError, IdeResult, IpcBytes, RequestId};
use ide_vfs::FileEntry;
use ide_workspace::DeletionUndo;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[command(trust = always)]
pub async fn fs_entry_kind(host: &Host, path: PathBuf) -> IdeResult<ide_vfs::EntryKind> {
    host.blocking(move || {
        let meta = std::fs::metadata(path).map_err(|e| match e.kind() {
            // A parent folder was replaced by a file.
            std::io::ErrorKind::NotADirectory => IdeError::invalid(e.to_string()),
            _ => e.into(),
        })?;
        Ok(if meta.is_dir() { ide_vfs::EntryKind::Dir } else { ide_vfs::EntryKind::File })
    })
    .await
}

/// The folder of the Java package `name` in the first of `roots` (folders or `<archive>!`) that has
/// it, preferring one that also has the longer package `within`.
#[command(trust = always)]
pub async fn fs_find_package_dir(
    host: &Host,
    roots: Vec<PathBuf>,
    name: String,
    within: Option<String>,
) -> IdeResult<Option<ide_core::IpcPath>> {
    host.blocking(move || Ok(ide_vfs::find_package_dir(&roots, &name, within.as_deref()).map(Into::into))).await
}

/// Rejects relative paths and any `..` parent traversal without touching the filesystem.
fn reject_parent_traversal(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => return None,
            Component::Normal(c) => out.push(c),
        }
    }
    Some(out)
}

/// Resolves symlinks for a path inside the window's project roots and returns its canonical path.
/// Rejects relative paths, `..` parent traversal, and paths outside those roots before touching
/// the filesystem, and rejects symlink targets that canonicalize outside those roots.
#[command(trust = always)]
pub async fn fs_canonicalize(host: &Host, window: &str, path: PathBuf) -> IdeResult<ide_core::IpcPath> {
    let project = host.project(window)?;
    host.blocking(move || {
        let Some(clean) = reject_parent_traversal(&path) else {
            return Err(IdeError::invalid(format!("{}: outside the project", path.display())));
        };
        let raw_roots: Vec<PathBuf> = std::iter::once(project.root.clone()).chain(project.content_roots()).collect();
        let canonical_roots: Vec<PathBuf> = raw_roots.iter().filter_map(|r| dunce::canonicalize(r).ok()).collect();
        let mut allowed_lexical: Vec<PathBuf> = raw_roots.iter().filter_map(|r| reject_parent_traversal(r)).collect();
        allowed_lexical.extend(canonical_roots.iter().cloned());
        if !inside_any_root(&clean, &allowed_lexical) {
            return Err(IdeError::invalid(format!("{}: outside the project", path.display())));
        }
        let real = dunce::canonicalize(&clean)
            .map_err(|_| IdeError::not_found(format!("{}: no such file", path.display())))?;
        if !inside_any_root(&real, &canonical_roots) {
            return Err(IdeError::invalid(format!("{}: outside the project", path.display())));
        }
        Ok(real.into())
    })
    .await
}

#[command(trust = always)]
pub async fn fs_compare_directories(
    host: &Host,
    window: &str,
    left: PathBuf,
    right: PathBuf,
    mode: ide_vfs::DirectoryCompareMode,
    request: RequestId,
    on_progress: Channel<ide_vfs::DirectoryCompareProgress>,
) -> IdeResult<Vec<ide_vfs::DirectoryCompareEntry>> {
    // LightEdit (`openidea diff dirA dirB` without a project) compares without project excludes.
    let (root, excludes) = match window_project(host, window)? {
        Some(project) => (Some(project.root.clone()), project.exclude_globs()),
        None => (None, Vec::new()),
    };
    let cancel = host.begin_request(request);
    let result = host
        .blocking(move || {
            let last = std::cell::Cell::new(std::time::Instant::now() - std::time::Duration::from_secs(1));
            ide_vfs::compare_directories(&left, &right, mode, root.as_deref(), &excludes, &cancel, |p| {
                // Bound IPC traffic even when hashing multi-gigabyte files.
                if last.get().elapsed() >= std::time::Duration::from_millis(80) || p.total == Some(p.compared) {
                    let _ = on_progress.send(p);
                    last.set(std::time::Instant::now());
                }
            })
        })
        .await;
    host.end_request(request);
    result
}

fn comparison_entry_path(path: &Path) -> IdeResult<()> {
    if path.as_os_str().is_empty() || path.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        return Err(IdeError::invalid("expected a relative comparison entry path"));
    }
    Ok(())
}

/// The window's project, or `None` when it has none (LightEdit). Other failures are returned.
fn window_project(host: &Host, window: &str) -> IdeResult<Option<std::sync::Arc<Project>>> {
    match host.project(window) {
        Ok(project) => Ok(Some(project)),
        Err(e) if e.kind == ide_core::error::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn copy_entry(
    project: Option<&Project>,
    source_root: &Path,
    destination_root: &Path,
    path: &Path,
    overwrite: bool,
) -> IdeResult<()> {
    let from = source_root.join(path);
    let to = destination_root.join(path);
    let Some(project) = project else {
        return ide_vfs::copy_merge(&from, &to, overwrite, None, &[], (source_root, destination_root));
    };
    if overwrite {
        project.history.record_deletion(&to, DELETE_SNAPSHOT_LIMIT);
    }
    project.with_disk_sync(|| {
        ide_vfs::copy_merge(
            &from,
            &to,
            overwrite,
            Some(&project.root),
            &project.exclude_globs(),
            (source_root, destination_root),
        )
    })
}

#[command(trust = always)]
pub async fn fs_copy_merge(
    host: &Host,
    window: &str,
    source_root: PathBuf,
    destination_root: PathBuf,
    path: PathBuf,
    overwrite: bool,
) -> IdeResult<()> {
    comparison_entry_path(&path)?;
    let project = host.project(window)?;
    host.blocking(move || copy_entry(Some(&project), &source_root, &destination_root, &path, overwrite)).await
}

/// Runs Compare Directories' synchronisation operations in order. A failed operation is
/// reported and the rest still run; cancellation stops before the next one.
#[command(trust = always)]
pub async fn fs_synchronize_directories(
    host: &Host,
    window: &str,
    left: PathBuf,
    right: PathBuf,
    operations: Vec<ide_vfs::DirectorySyncOperation>,
    request: RequestId,
    on_progress: Channel<ide_vfs::DirectorySyncProgress>,
) -> IdeResult<Vec<ide_vfs::DirectorySyncFailure>> {
    for op in &operations {
        comparison_entry_path(Path::new(&op.path))?;
    }
    if [&left, &right].iter().any(|root| ide_vfs::is_archive_comparison_root(root)) {
        return Err(IdeError::invalid("Archives are read-only and cannot be synchronized"));
    }
    // Without a project (LightEdit) copies skip Local History; deletions still go to the Trash.
    let project = window_project(host, window)?;
    let cancel = host.begin_request(request);
    let result = host
        .blocking(move || {
            use ide_vfs::DirectorySyncAction::*;
            let total = operations.len() as u32;
            let mut failures = Vec::new();
            for (done, op) in operations.into_iter().enumerate() {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                let _ = on_progress.send(ide_vfs::DirectorySyncProgress {
                    done: done as u32,
                    total,
                    path: op.path.clone(),
                });
                let path = Path::new(&op.path);
                let result = match op.action {
                    CopyToLeft => copy_entry(project.as_deref(), &right, &left, path, op.overwrite),
                    CopyToRight => copy_entry(project.as_deref(), &left, &right, path, op.overwrite),
                    DeleteLeft => delete_recorded(project.as_deref(), &left.join(path), false, false).map(|_| ()),
                    DeleteRight => delete_recorded(project.as_deref(), &right.join(path), false, false).map(|_| ()),
                };
                if let Err(e) = result {
                    failures.push(ide_vfs::DirectorySyncFailure {
                        path: op.path,
                        action: op.action,
                        message: e.message,
                    });
                }
            }
            let _ = on_progress.send(ide_vfs::DirectorySyncProgress { done: total, total, path: String::new() });
            Ok(failures)
        })
        .await;
    host.end_request(request);
    result
}

/// Files of a deleted folder snapshotted in Local History.
const DELETE_SNAPSHOT_LIMIT: usize = 2000;

/// Exclusion root and repo-anchored exclude globs for `path`, shared by [`fs_read_dir`]
/// and recursive walkers so both apply the exact same exclusion rules.
fn dir_excludes_for(p: &Project, path: &Path) -> (PathBuf, Vec<String>) {
    // An attached project's folders follow its own exclusions.
    let root = p.root_of(path);
    let globs = p.exclude_globs_in(&root);
    // `read_dir` matches relative to the enclosing repository: re-anchor
    // root patterns (`/build`) when the project is a repo subfolder. The
    // watcher already found the project folder's repository; on a network
    // share each `.git` probe up the tree is a round trip.
    let repo = if root == p.root && p.watcher.root() == p.root {
        p.watcher.repo_root().map(Path::to_path_buf)
    } else {
        root.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
    };
    let excludes =
        match repo.as_deref().and_then(|r| root.strip_prefix(r).ok()).filter(|rel| !rel.as_os_str().is_empty()) {
            Some(rel) => {
                let rel = rel.to_string_lossy().replace('\\', "/");
                globs.into_iter().map(|g| if g.starts_with('/') { format!("/{rel}{g}") } else { g }).collect()
            }
            None => globs,
        };
    (root, excludes)
}

/// Precompiled ignore/exclude filter sharing [`fs_read_dir`]'s exact rules so recursive
/// directory walks evaluate `.gitignore`/`.ignore`, `files.exclude`, `files.ignoredNames`,
/// and `projectStructure.excluded` identically without recompiling matchers per folder.
pub(crate) struct DirFilter {
    exclude_base: PathBuf,
    excludes: ide_vfs::ExcludeMatcher,
    gitignore: Arc<ide_vfs::GitignoreStack>,
}

impl DirFilter {
    pub(crate) fn for_dir(p: &Project, dir: &Path) -> Self {
        let (root, excludes) = dir_excludes_for(p, dir);
        let (gitignore, exclude_base) = if root != p.root {
            let rules = Arc::new(ide_vfs::GitignoreStack::cached(&root));
            let base = rules.repo_root().unwrap_or(&root).to_path_buf();
            (rules, base)
        } else if dir.starts_with(p.watcher.root()) {
            let rules = p.watcher.ignore_rules();
            let base = rules.repo_root().unwrap_or(p.watcher.root()).to_path_buf();
            (rules, base)
        } else {
            let rules = Arc::new(ide_vfs::GitignoreStack::cached(dir));
            let base = rules.repo_root().unwrap_or(dir).to_path_buf();
            (rules, base)
        };
        Self { exclude_base, excludes: ide_vfs::ExcludeMatcher::new(&excludes), gitignore }
    }

    /// True when [`fs_read_dir`] would mark `path` as `ignored` or `excluded`.
    pub(crate) fn is_ignored_or_excluded(&self, path: &Path, is_dir: bool) -> bool {
        let rel = path.strip_prefix(&self.exclude_base).unwrap_or(path);
        self.excludes.is_excluded(rel) || self.gitignore.is_ignored(path, is_dir)
    }
}

#[command(trust = always)]
pub async fn fs_read_dir(host: &Host, window: &str, path: PathBuf) -> IdeResult<Vec<FileEntry>> {
    // Runs on the blocking pool: on a network share (`\\wsl.localhost`) every stat is slow.
    let project = host.project(window);
    host.blocking(move || {
        let Ok(p) = project else { return ide_vfs::read_dir(&path, &[]) };
        let (root, excludes) = dir_excludes_for(&p, &path);
        if root != p.root {
            // An external member is outside the primary watcher but still has its own exclusion root.
            return ide_vfs::read_dir_in(&path, &root, &excludes);
        }
        p.watcher.read_dir(&path, &excludes)
    })
    .await
}

fn notify_vcs_of_created_file(project: &Project, path: &Path) {
    let paths = &[path.to_path_buf()];
    let result = project.with_backend_of(path, |backend| match super::svn::as_svn(backend) {
        // New SVN paths go through the same frontend confirmation as Git's.
        Some(wc) => wc.restore_recreated_files(paths),
        None => backend.files_added(paths),
    });
    if let Err(e) = result {
        tracing::debug!("vcs files_added for {}: {e}", path.display());
    }
}

/// Creates an empty file; inside a project, honours the EditorConfig
/// `charset` (writes the BOM for `utf-8-bom` / UTF-16).
#[command(trust = always)]
pub fn fs_create_file(host: &Host, window: &str, path: PathBuf) -> IdeResult<()> {
    match host.project(window) {
        Ok(p) => {
            let defaults = p.documents.file_defaults();
            if defaults.editorconfig {
                ide_workspace::editorconfig::create_file(p.documents.editorconfig(), &path)?;
            } else {
                ide_vfs::create_file(&path)?;
            }
            // No EditorConfig charset: File Encodings › "Create UTF-8 files with BOM".
            let empty = std::fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(false);
            let bom = defaults.new_file_bytes();
            if empty && !bom.is_empty() {
                std::fs::write(&path, bom)?;
            }
            notify_vcs_of_created_file(&p, &path);
            Ok(())
        }
        Err(_) => ide_vfs::create_file(&path),
    }
}

#[command(trust = always)]
pub async fn fs_create_file_bytes(host: &Host, window: &str, path: PathBuf, data: IpcBytes) -> IdeResult<()> {
    let project = host.project(window).ok();
    host.blocking(move || {
        ide_vfs::create_file_bytes(&path, &data)?;
        if let Some(p) = project {
            notify_vcs_of_created_file(&p, &path);
        }
        Ok(())
    })
    .await
}

/// Creates the file `path` with `data` inside `window`'s project (its folder or a content root), with the folders
/// it needs. Each folder is resolved before the next one is made, so a symlinked folder cannot lead the file out of
/// the project. Fails when the file exists.
#[command(trust = always)]
pub async fn fs_create_project_file(host: &Host, window: &str, path: PathBuf, data: IpcBytes) -> IdeResult<()> {
    let project = host.project(window)?;
    let roots: Vec<PathBuf> = std::iter::once(project.root.clone())
        .chain(project.content_roots())
        .filter_map(|root| dunce::canonicalize(root).ok())
        .collect();
    host.blocking(move || {
        let outside = || IdeError::invalid(format!("{}: outside the project", path.display()));
        let lexical = path.is_absolute() && !path.components().any(|c| c == std::path::Component::ParentDir);
        let parent = path.parent().filter(|_| lexical && path.file_name().is_some()).ok_or_else(outside)?;
        let inside = |dir: &Path| -> IdeResult<()> {
            let real = dunce::canonicalize(dir).map_err(|_| outside())?;
            if inside_any_root(&real, &roots) { Ok(()) } else { Err(outside()) }
        };
        let mut missing = Vec::new();
        let mut existing = parent;
        while !existing.exists() {
            missing.push(existing);
            existing = existing.parent().ok_or_else(outside)?;
        }
        inside(existing)?;
        for dir in missing.into_iter().rev() {
            match std::fs::create_dir(dir) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
                _ => inside(dir)?,
            }
        }
        // A new file is never opened through a symlink: `create_new` refuses any existing name.
        ide_vfs::create_file_bytes(&path, &data)?;
        if let Err(e) = project.with_backend_of(&path, |r| r.files_added(std::slice::from_ref(&path))) {
            tracing::debug!("vcs files_added for {}: {e}", path.display());
        }
        Ok(())
    })
    .await
}

#[command(trust = always)]
pub async fn fs_create_dir(path: PathBuf) -> IdeResult<()> {
    super::blocking(move || ide_vfs::create_dir(&path)).await
}

/// The scratch files' folder of this host (`<data dir>/scratches`), created. A remote window
/// keeps its scratches on the server, where its file commands run.
#[command(trust = always)]
pub async fn fs_scratches_dir(host: &Host) -> IdeResult<ide_core::IpcPath> {
    let dir = host.data_dir.join("scratches");
    host.blocking(move || {
        std::fs::create_dir_all(&dir)?;
        Ok(dir.into())
    })
    .await
}

/// Toggle Read-only Attribute: sets the writable bit (and the open document's
/// state). Returns whether the file is read-only now.
/// Off the main thread: opening a file for edit can ask a server (`svn lock`, `p4 edit`) and
/// wait for a login.
#[command(trust = always)]
pub async fn fs_set_writable(host: &Host, window: &str, path: PathBuf, writable: bool) -> IdeResult<bool> {
    let project = host.project(window).ok();
    host.blocking(move || match project {
        Some(p) => {
            // A checkout backend keeps files read-only until opened for edit (`p4 edit`), so
            // its server learns about the change to come. `backend_of` is empty unless trusted.
            if writable
                && let Some(backend) = p.backend_of(&path)
                && backend.open_for_edit(std::slice::from_ref(&path))?
            {
                p.vcs_changed();
            }
            p.documents.set_writable(&path, writable)
        }
        None => ide_vfs::set_writable(&path, writable).map(|()| !writable),
    })
    .await
}

/// Moves an item to the Trash; `permanently` skips it. Without a Trash the item stays and the error
/// carries `ErrorData::TrashUnavailable`. Moving to the trash can take a while (large trees): kept
/// off the main thread.
#[command(trust = always)]
pub async fn fs_delete(host: &Host, window: &str, path: PathBuf, permanently: Option<bool>) -> IdeResult<()> {
    delete_with_history(host, window, path, false, permanently == Some(true)).await.map(|_| ())
}

/// Moves an item to the Trash (`permanently`: deletes it) and returns the snapshot for Project
/// View Undo.
#[command(trust = always)]
pub async fn fs_delete_with_undo(
    host: &Host,
    window: &str,
    path: PathBuf,
    permanently: Option<bool>,
) -> IdeResult<DeletionUndo> {
    delete_with_history(host, window, path, true, permanently == Some(true)).await
}

/// Whether this host, where the window's file commands run, has a Trash for [`fs_delete`].
#[command(trust = always)]
pub fn fs_has_trash() -> bool {
    ide_vfs::has_trash()
}

async fn delete_with_history(
    host: &Host,
    window: &str,
    path: PathBuf,
    undoable: bool,
    permanently: bool,
) -> IdeResult<DeletionUndo> {
    let project = if undoable { Some(host.project(window)?) } else { host.project(window).ok() };
    host.blocking(move || delete_recorded(project.as_deref(), &path, undoable, permanently)).await
}

pub(crate) fn delete_recorded(
    project: Option<&Project>,
    path: &Path,
    undoable: bool,
    permanently: bool,
) -> IdeResult<DeletionUndo> {
    let paths = ide_workspace::file_ops::deletion_paths(path)?;
    let mut undo = DeletionUndo::default();
    if let Some(p) = project {
        if undoable {
            undo = p.history.capture_deletion_undo(&paths, DELETE_SNAPSHOT_LIMIT);
        } else {
            for pth in &paths {
                p.history.record_deletion(pth, DELETE_SNAPSHOT_LIMIT);
            }
        }
    }
    if permanently {
        ide_workspace::file_ops::delete_permanently(path)?;
    } else {
        ide_workspace::file_ops::delete(path)?;
    }
    // A checkout backend opens the paths for delete; Git's hook is a no-op.
    if let Some(p) = project {
        let _ = p.with_backend_of(path, |r| r.files_deleted(&paths));
    }
    Ok(undo)
}

#[command(trust = always)]
pub async fn fs_undo_delete(host: &Host, window: &str, undo: DeletionUndo) -> IdeResult<Vec<ide_core::IpcPath>> {
    let project = host.project(window)?;
    host.blocking(move || {
        let wanted = undo.paths();
        let skipped = project.history.restore_deletion_undo(undo);
        // The Delete scheduled the files for deletion in a working copy (`files_deleted`): Undo
        // takes that back, keeping the restored content. Git records deletions at commit time
        // (a file it dropped from the index because it was only added comes back unversioned).
        // One call per working copy: its first folder takes the tree below with it anyway.
        let mut by_backend: Vec<(std::sync::Arc<dyn ide_vcs::Backend>, Vec<PathBuf>)> = Vec::new();
        for path in wanted.iter().filter(|p| !skipped.iter().any(|s| s.0 == **p)) {
            let Some(backend) = project.backend_of(path).filter(|b| b.kind() != ide_vcs::VcsKind::Git) else {
                continue;
            };
            match by_backend.iter_mut().find(|(b, _)| b.root() == backend.root()) {
                Some((_, paths)) => paths.push(path.clone()),
                None => by_backend.push((backend, vec![path.clone()])),
            }
        }
        for (backend, paths) in by_backend {
            // The files are back either way; still scheduled for deletion, they would go at commit.
            // Only the rows the Delete made deleted: an added or moved file it left as it was
            // keeps its schedule (unstaging it would make it unversioned).
            let deleted = backend.status_paths(&paths).map(|rows| {
                rows.into_iter()
                    .filter(|f| f.unstaged == Some(ide_vcs::ChangeKind::Deleted) && f.path.0.exists())
                    .map(|f| f.path.0)
                    .collect::<Vec<_>>()
            });
            if let Err(e) =
                deleted.and_then(|deleted| if deleted.is_empty() { Ok(()) } else { backend.unstage(&deleted) })
            {
                tracing::warn!("undo of delete in {}: {e}", backend.root().display());
                project.sink.emit(ide_core::IdeEvent::Notify {
                    level: ide_core::event::NotifyLevel::Warning,
                    title: "The restored files are still scheduled for deletion".into(),
                    body: Some(e.message),
                });
            }
        }
        Ok(skipped)
    })
    .await
}

#[command(trust = always)]
pub async fn fs_copy(host: &Host, window: &str, from: PathBuf, to: PathBuf) -> IdeResult<()> {
    let project = host.project(window).ok();
    host.blocking(move || {
        ide_workspace::file_ops::copy(&from, &to)?;
        if let Some(p) = project {
            notify_vcs_of_created_file(&p, &to);
        }
        Ok(())
    })
    .await
}

/// Whether both paths reach the same file, however they are spelled; fails when either is missing.
#[command(trust = always)]
pub async fn fs_same_file(host: &Host, a: PathBuf, b: PathBuf) -> IdeResult<bool> {
    host.blocking(move || ide_vfs::same_file(&a, &b)).await
}

#[command(trust = always)]
pub async fn fs_rename(host: &Host, window: &str, from: PathBuf, to: PathBuf) -> IdeResult<()> {
    let project = host.project(window).ok();
    host.blocking(move || {
        let companions = super::refactor::companions(&[ide_workspace::FileMove {
            from: from.clone().into(),
            to: to.clone().into(),
        }]);
        ide_workspace::file_ops::rename(&from, &to)?;
        if let Some(p) = project {
            super::refactor::record_moves(&p, &[(from, to)], &companions, None);
        }
        Ok(())
    })
    .await
}

/// Reads a text file without opening it as a document (previews, quick
/// definition). Prefers the unsaved buffer when the file is open.
#[command(trust = always)]
pub async fn fs_read_text(host: &Host, window: &str, path: PathBuf) -> IdeResult<String> {
    let project = host.project(window).ok();
    host.blocking(move || match project {
        Some(p) => p.text_of(&path),
        None => Ok(ide_vfs::load_text(&path)?.text),
    })
    .await
}

/// The file `window` may hand to the OS's default application: `path` itself, resolved, when it is a
/// file inside the window's project (its folder or a content root). The window must be trusted and
/// open locally; a remote window's files live on its own machine and are not launched here.
pub fn system_open_target(host: &Host, window: &str, path: PathBuf) -> IdeResult<PathBuf> {
    host.require_trust(window)?;
    let project = host.project(window)?;
    let real =
        dunce::canonicalize(&path).map_err(|_| IdeError::not_found(format!("{}: no such file", path.display())))?;
    if !real.is_file() {
        return Err(IdeError::invalid(format!("{}: not a file", path.display())));
    }
    let roots: Vec<PathBuf> = std::iter::once(project.root.clone())
        .chain(project.content_roots())
        .filter_map(|root| dunce::canonicalize(root).ok())
        .collect();
    if !inside_any_root(&real, &roots) {
        return Err(IdeError::invalid(format!("{}: outside the project", path.display())));
    }
    Ok(real)
}

/// Whether `path` lies inside one of `roots`, comparing whole path components (`/a/bc` is not inside `/a/b`).
pub(crate) fn inside_any_root(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

#[cfg(test)]
mod tests {
    use super::{copy_entry, fs_canonicalize, fs_create_project_file, inside_any_root, window_project};
    use crate::{Host, HostConfig};
    use ide_core::error::ErrorKind;
    use std::path::{Path, PathBuf};

    #[test]
    fn system_open_is_limited_to_paths_inside_a_project_root() {
        let roots = vec![PathBuf::from("/work/app"), PathBuf::from("/work/shared")];
        assert!(inside_any_root(Path::new("/work/app/docs/spec.pdf"), &roots));
        assert!(inside_any_root(Path::new("/work/shared/a.docx"), &roots));
        assert!(inside_any_root(Path::new("/work/app"), &roots));
        assert!(!inside_any_root(Path::new("/work/app2/spec.pdf"), &roots));
        assert!(!inside_any_root(Path::new("/home/me/.ssh/id_rsa"), &roots));
        assert!(!inside_any_root(Path::new("/work/spec.pdf"), &[]));
    }

    #[tokio::test]
    async fn an_entry_below_a_file_is_reported_as_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let host = Host::new(HostConfig::for_test(tmp.path()));
        let file = tmp.path().join("config");
        std::fs::write(&file, "").unwrap();
        let below = super::fs_entry_kind(&host, file.join("values")).await.unwrap_err();
        // Windows says `NotFound`.
        assert!(matches!(below.kind, ErrorKind::InvalidInput | ErrorKind::NotFound));
    }

    #[tokio::test]
    async fn directory_sync_works_without_a_project_only_when_there_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let (root, left, right) = (base.join("project"), base.join("left"), base.join("right"));
        for dir in [&root, &left, &right] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let host = Host::new(HostConfig { local_data_dir: base.join("local"), ..HostConfig::for_test(&base) });
        host.open_project("main", &root).unwrap();
        assert!(window_project(&host, "main").unwrap().is_some());
        // A LightEdit window has no project: comparison and synchronisation run without one.
        assert!(window_project(&host, "light-edit").unwrap().is_none());

        std::fs::write(left.join("a.txt"), "new").unwrap();
        std::fs::write(right.join("a.txt"), "old").unwrap();
        copy_entry(None, &left, &right, Path::new("a.txt"), true).unwrap();
        assert_eq!(std::fs::read_to_string(right.join("a.txt")).unwrap(), "new");
        // Without overwrite an existing destination is refused, with or without a project.
        std::fs::write(right.join("a.txt"), "kept").unwrap();
        assert!(copy_entry(None, &left, &right, Path::new("a.txt"), false).is_err());
        assert_eq!(std::fs::read_to_string(right.join("a.txt")).unwrap(), "kept");
    }

    #[tokio::test]
    async fn fs_canonicalize_enforces_window_project_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let root = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let inside = root.join("guide.mdx");
        std::fs::write(&inside, "# Guide").unwrap();
        let secret = outside.join("secret.ts");
        std::fs::write(&secret, "export const secret = 1;").unwrap();

        let host = Host::new(HostConfig { local_data_dir: base.join("local"), ..HostConfig::for_test(&base) });
        host.open_project("main", &root).unwrap();

        // Valid path inside the window's project root succeeds with its canonical path.
        let resolved = fs_canonicalize(&host, "main", inside.clone()).await.unwrap();
        assert_eq!(resolved.0, dunce::canonicalize(&inside).unwrap());

        // Path outside the project (existing or nonexistent) is rejected with InvalidInput before touching disk.
        let outside_existing = fs_canonicalize(&host, "main", secret.clone()).await.unwrap_err();
        assert_eq!(outside_existing.kind, ErrorKind::InvalidInput);
        let outside_missing = fs_canonicalize(&host, "main", outside.join("does-not-exist.ts")).await.unwrap_err();
        assert_eq!(outside_missing.kind, ErrorKind::InvalidInput);

        // Parent traversal (`..`) is rejected even when lexically inside the project root.
        let traversal = fs_canonicalize(&host, "main", root.join("../outside/secret.ts")).await.unwrap_err();
        assert_eq!(traversal.kind, ErrorKind::InvalidInput);
        let in_root_parent = fs_canonicalize(&host, "main", root.join("sub/../guide.mdx")).await.unwrap_err();
        assert_eq!(in_root_parent.kind, ErrorKind::InvalidInput);

        // Symlink inside the project pointing outside (directly or via `..`) is rejected.
        #[cfg(unix)]
        {
            let link = root.join("link.ts");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let escaped = fs_canonicalize(&host, "main", link).await.unwrap_err();
            assert_eq!(escaped.kind, ErrorKind::InvalidInput);

            let dir_link = root.join("dir-link");
            std::os::unix::fs::symlink(&outside, &dir_link).unwrap();
            let symlink_parent =
                fs_canonicalize(&host, "main", dir_link.join("../outside/secret.ts")).await.unwrap_err();
            assert_eq!(symlink_parent.kind, ErrorKind::InvalidInput);
        }

        // Unknown window with no open project is rejected.
        assert!(fs_canonicalize(&host, "other", inside).await.is_err());
    }

    #[tokio::test]
    async fn project_files_are_created_inside_the_project_only() {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let (root, outside) = (base.join("project"), base.join("outside"));
        std::fs::create_dir_all(root.join("src/main")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let host = Host::new(HostConfig { local_data_dir: base.join("local"), ..HostConfig::for_test(&base) });
        host.open_project("main", &root).unwrap();
        let create = |path: PathBuf| fs_create_project_file(&host, "main", path, ide_core::IpcBytes(b"x".to_vec()));

        let test = root.join("src/test/kotlin/shop/FooTest.kt");
        create(test.clone()).await.unwrap();
        assert_eq!(std::fs::read_to_string(&test).unwrap(), "x");
        assert_eq!(create(test).await.unwrap_err().kind, ErrorKind::AlreadyExists);
        assert_eq!(create(root.join("../outside/a.kt")).await.unwrap_err().kind, ErrorKind::InvalidInput);
        assert_eq!(create(outside.join("a.kt")).await.unwrap_err().kind, ErrorKind::InvalidInput);

        // A symlinked test root that leads out of the project gets no folder and no file.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("src/linked")).unwrap();
            let err = create(root.join("src/linked/kotlin/shop/FooTest.kt")).await.unwrap_err();
            assert_eq!(err.kind, ErrorKind::InvalidInput);
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
            std::os::unix::fs::symlink(outside.join("b.kt"), root.join("src/main/b.kt")).unwrap();
            create(root.join("src/main/b.kt")).await.unwrap_err();
            assert!(!outside.join("b.kt").exists());
        }
    }
}

ide_command::domain!(
    fs:
    fs_canonicalize,
    fs_compare_directories,
    fs_copy,
    fs_copy_merge,
    fs_create_dir,
    fs_create_file,
    fs_create_file_bytes,
    fs_create_project_file,
    fs_delete,
    fs_delete_with_undo,
    fs_entry_kind,
    fs_find_package_dir,
    fs_has_trash,
    fs_read_dir,
    fs_read_text,
    fs_rename,
    fs_same_file,
    fs_scratches_dir,
    fs_set_writable,
    fs_synchronize_directories,
    fs_undo_delete,
);
