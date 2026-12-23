//! Folders of this user in the system temporary folder.
//!
//! `/tmp` is shared by every user on Linux, so a fixed name there (`/tmp/karyoforge-gradle`) can be
//! created first by another user, who then controls the scripts, argument files and binaries
//! written into it. Everything goes under `<temp>/karyoforge-<uid>`, created owner-only; when that
//! name belongs to someone else or is a symbolic link, under a folder of a random name instead.

use std::io;
use std::path::{Path, PathBuf};

/// The product's own name, so that it shares no folder with the product it derives from.
const NAME: &str = "karyoforge";

/// `<temp>/karyoforge-<uid>/<name>`, created when missing. `name` is a plain folder name.
pub fn dir(name: &str) -> io::Result<PathBuf> {
    debug_assert!(!name.is_empty() && !name.contains(['/', '\\']), "{name}");
    let dir = root()?.join(name);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Writes `bytes` to `path` with owner-only (`0o600`) permissions on Unix, syncing before return.
/// Any existing file at `path` is removed first on Unix so looser permissions cannot linger.
#[cfg(unix)]
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// The app data / temp directory is the user's own on non-Unix platforms.
#[cfg(not(unix))]
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    std::fs::write(path, bytes)
}

#[cfg(unix)]
fn root() -> io::Result<PathBuf> {
    static TAKEN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(own) = TAKEN.get() {
        return Ok(own.clone());
    }
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let root = std::env::temp_dir().join(format!("{NAME}-{uid}"));
    if !claim(&root)? {
        // Someone else took the name: a fresh folder of a random name for the rest of this run,
        // rather than no temporary files at all.
        let own = unique(&root)?;
        return Ok(TAKEN.get_or_init(|| own).clone());
    }
    Ok(root)
}

/// Creates the folder `path` when missing and closes it to other users; false when the name belongs to someone
/// else or is no folder (a symbolic link).
#[cfg(unix)]
fn claim(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(path)?;
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        return Ok(false);
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(true)
}

/// Windows keeps the temporary folder per user.
#[cfg(not(unix))]
fn claim(path: &Path) -> io::Result<bool> {
    std::fs::create_dir_all(path).map(|()| true)
}

/// `<temp>/<name>`, whose path is saved in projects and so has to stay: created owner-only, or `dir(fallback)`
/// while the name is someone else's.
pub fn fixed(name: &str, fallback: &str) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(name);
    if claim(&path)? { Ok(path) } else { dir(fallback) }
}

/// `<root>-XXXXXX`, created owner-only by `mkdtemp`.
#[cfg(unix)]
fn unique(root: &Path) -> io::Result<PathBuf> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut template = root.as_os_str().as_bytes().to_vec();
    template.extend_from_slice(b"-XXXXXX\0");
    // SAFETY: `template` is a writable, NUL-terminated buffer that outlives the call.
    if unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    template.pop();
    Ok(PathBuf::from(std::ffi::OsString::from_vec(template)))
}

/// The temporary folder is the user's own (`%LOCALAPPDATA%\Temp`).
#[cfg(not(unix))]
fn root() -> io::Result<PathBuf> {
    Ok(std::env::temp_dir().join(NAME))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn folders_are_under_an_owner_only_root() {
        let made = dir("private-temp-test").unwrap();
        let root = made.parent().unwrap();
        let meta = std::fs::symlink_metadata(root).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), unsafe { libc::geteuid() });
        assert!(root.starts_with(std::env::temp_dir()));
        assert!(root.file_name().unwrap().to_string_lossy().starts_with("karyoforge-"), "{root:?}");
        assert!(made.is_dir());
        // A root left group- or world-accessible is narrowed again.
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir("private-temp-test").unwrap();
        assert_eq!(std::fs::symlink_metadata(root).unwrap().mode() & 0o777, 0o700);
        let _ = std::fs::remove_dir(&made);
    }

    #[test]
    fn a_taken_name_falls_back_to_a_fresh_owner_only_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let a = unique(&tmp.path().join("karyoforge-1")).unwrap();
        let b = unique(&tmp.path().join("karyoforge-1")).unwrap();
        assert_ne!(a, b);
        assert!(a.file_name().unwrap().to_string_lossy().starts_with("karyoforge-1-"));
        assert_eq!(std::fs::symlink_metadata(&a).unwrap().mode() & 0o777, 0o700);
    }
}
