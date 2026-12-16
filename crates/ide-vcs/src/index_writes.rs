//! Identities of index files last written by status, shared with filesystem watchers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::SystemTime;

#[derive(PartialEq, Eq, Clone)]
struct Identity {
    len: u64,
    modified: SystemTime,
}

fn identity(path: &Path) -> Option<Identity> {
    let metadata = path.metadata().ok()?;
    Some(Identity { len: metadata.len(), modified: metadata.modified().ok()? })
}

/// The index as it was when a status run opened it, so the run can tell whether
/// something else rewrote it before its stat-refresh write-back lands.
#[derive(PartialEq, Eq, Clone)]
pub(crate) struct Stamp(Option<Identity>);

pub(crate) fn stamp(path: &Path) -> Stamp {
    Stamp(identity(path))
}

impl Stamp {
    /// Whether the index still has the identity it had when the stamp was taken.
    pub(crate) fn still_holds(&self, path: &Path) -> bool {
        identity(path) == self.0
    }
}

#[derive(Default)]
pub(crate) struct IndexWrites(HashMap<PathBuf, Identity>);

pub(crate) fn lock() -> MutexGuard<'static, IndexWrites> {
    static WRITES: OnceLock<Mutex<IndexWrites>> = OnceLock::new();
    WRITES.get_or_init(Mutex::default).lock().unwrap_or_else(|p| p.into_inner())
}

impl IndexWrites {
    pub(crate) fn record(&mut self, path: &Path) {
        let Ok(path) = path.canonicalize() else { return };
        // Bound memory even when many repositories are opened over the process lifetime.
        if self.0.len() >= 256 && !self.0.contains_key(&path) {
            self.0.clear();
        }
        if let Some(identity) = identity(&path) {
            self.0.insert(path, identity);
        }
    }
}

#[derive(Default)]
struct Exclusion {
    writing: bool,
    commands: usize,
}

fn exclusion() -> &'static (Mutex<Exclusion>, Condvar) {
    static EXCLUSION: OnceLock<(Mutex<Exclusion>, Condvar)> = OnceLock::new();
    EXCLUSION.get_or_init(Default::default)
}

fn change(update: impl FnOnce(&mut Exclusion)) {
    let (state, changed) = exclusion();
    update(&mut state.lock().unwrap_or_else(|p| p.into_inner()));
    changed.notify_all();
}

/// Held by status while it writes the refreshed index back under `index.lock`.
pub(crate) struct WriteBack(());

impl WriteBack {
    /// `None` while one of our own index-writing commands runs: the write-back is skipped, never waited
    /// for, so a long hook cannot hold up status.
    pub(crate) fn begin() -> Option<Self> {
        let mut state = exclusion().0.lock().unwrap_or_else(|p| p.into_inner());
        if state.commands > 0 || state.writing {
            return None;
        }
        state.writing = true;
        Some(Self(()))
    }
}

impl Drop for WriteBack {
    fn drop(&mut self) {
        change(|state| state.writing = false);
    }
}

/// Held for the run of a git command we start that takes `index.lock` and is not retried (commit, merge, ...).
pub(crate) struct IndexCommand(());

impl IndexCommand {
    /// Waits for a write-back of ours in progress, which lasts for one index write.
    pub(crate) fn begin() -> Self {
        let (state, changed) = exclusion();
        let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
        while state.writing {
            state = changed.wait(state).unwrap_or_else(|p| p.into_inner());
        }
        state.commands += 1;
        Self(())
    }
}

impl Drop for IndexCommand {
    fn drop(&mut self) {
        change(|state| state.commands -= 1);
    }
}

/// Whether the current index still matches our last status write-back. Retain a
/// match for duplicate watcher notifications; invalidate it on an external write.
pub fn is_own_index_write(path: &Path) -> bool {
    let mut writes = lock();
    let Ok(path) = path.canonicalize() else { return false };
    if let Some(current) = identity(&path)
        && writes.0.get(&path) == Some(&current)
    {
        return true;
    }
    writes.0.remove(&path);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_are_scoped_to_paths_and_invalidated_by_metadata_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let first = tmp.path().join("index");
        let second = tmp.path().join("other-index");
        std::fs::write(&first, "first").unwrap();
        std::fs::write(&second, "first").unwrap();
        lock().record(&first);
        assert!(is_own_index_write(&first));
        assert!(!is_own_index_write(&second));
        let file = std::fs::File::options().write(true).open(&first).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        assert!(!is_own_index_write(&first));
        lock().record(&first);
        file.set_len(10).unwrap();
        assert!(!is_own_index_write(&first));
        std::fs::remove_file(&first).unwrap();
        assert!(!is_own_index_write(&first));
    }

    #[test]
    fn a_stamp_detects_an_external_rewrite_of_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let index = tmp.path().join("index");
        std::fs::write(&index, "ours").unwrap();
        let opened = stamp(&index);
        assert!(opened.still_holds(&index));
        // Another process (a `git switch`) replaces the index mid-status.
        std::fs::write(&index, "theirs").unwrap();
        assert!(!opened.still_holds(&index));
        // A missing index is a change too: git writes a fresh one on the next run.
        std::fs::remove_file(&index).unwrap();
        assert!(!opened.still_holds(&index));
    }
}
