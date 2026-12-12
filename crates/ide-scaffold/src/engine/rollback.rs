//! Only the staged tree has known ownership. An `after` step runs at the final path,
//! so anything new there (even under a generated folder) may belong to the user.

use ide_core::{CancellationToken, IdeError, IdeResult};
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};

pub(super) struct Staged {
    original: Metadata,
    content: Content,
}

enum Content {
    File(blake3::Hash),
    Dir(Vec<(OsString, Staged)>),
}

fn digest(path: &Path) -> std::io::Result<blake3::Hash> {
    Ok(blake3::Hasher::new().update_reader(fs::File::open(path)?)?.finalize())
}

fn same_entry(before: &Metadata, now: &Metadata) -> bool {
    if before.file_type() != now.file_type() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        before.dev() == now.dev() && before.ino() == now.ino()
    }
    #[cfg(not(unix))]
    {
        before.created().is_ok_and(|t| now.created().is_ok_and(|u| t == u))
    }
}

impl Staged {
    pub(super) fn record(project: &Path, cancel: &CancellationToken) -> IdeResult<Self> {
        let meta = project.symlink_metadata()?;
        if !meta.is_dir() {
            return Err(IdeError::invalid("The generated project must be a directory"));
        }
        Self::dir(project, meta, cancel, 0)
    }

    fn dir(path: &Path, original: Metadata, cancel: &CancellationToken, depth: usize) -> IdeResult<Self> {
        let mut children = Vec::new();
        for item in fs::read_dir(path)? {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            let entry = item?;
            let path = entry.path();
            let meta = path.symlink_metadata()?;
            // Leave symlinks, special files and very deep subtrees alone.
            let child = if meta.is_dir() && depth < 128 {
                Self::dir(&path, meta, cancel, depth + 1)?
            } else if meta.is_file() {
                Self { original: meta, content: Content::File(digest(&path)?) }
            } else {
                continue;
            };
            children.push((entry.file_name(), child));
        }
        Ok(Self { original, content: Content::Dir(children) })
    }

    /// Detach the tree before checking files so a save to the published path cannot race
    /// the subsequent unlink. Nothing under this recovery directory is recursively deleted.
    pub(super) fn rollback(self, target: &Path, keep_dir: bool) -> Option<PathBuf> {
        let parent = target.parent()?;
        let name = target.file_name()?;
        let Ok(recovery) = tempfile::Builder::new().prefix(".openidea-recovery-").tempdir_in(parent) else {
            return Some(target.to_owned());
        };
        let detached = recovery.path().join(name);
        if !target.symlink_metadata().is_ok_and(|meta| same_entry(&self.original, &meta))
            || fs::rename(target, &detached).is_err()
        {
            return Some(target.to_owned());
        }
        let recovery = recovery.keep();
        self.remove_unchanged(&detached, keep_dir);
        if detached.symlink_metadata().is_ok() && fs::rename(&detached, target).is_err() {
            // A new project now occupies the name. Tell the caller where the saved work is.
            return Some(detached);
        }
        let _ = fs::remove_dir(recovery);
        super::target_taken(target).then(|| target.to_owned())
    }

    fn remove_unchanged(self, path: &Path, keep_dir: bool) {
        let Ok(now) = path.symlink_metadata() else { return };
        if !same_entry(&self.original, &now) {
            return;
        }
        match self.content {
            Content::Dir(children) => {
                for (name, child) in children {
                    child.remove_unchanged(&path.join(name), false);
                }
                if !keep_dir {
                    // A concurrent addition makes this fail harmlessly.
                    let _ = fs::remove_dir(path);
                }
            }
            Content::File(hash) => {
                if now.len() == self.original.len()
                    && now.permissions() == self.original.permissions()
                    && now.modified().is_ok_and(|t| self.original.modified().is_ok_and(|u| t == u))
                    && digest(path).is_ok_and(|current| current == hash)
                {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}
