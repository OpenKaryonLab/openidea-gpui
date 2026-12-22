//! Create / rename / delete / copy.

use ide_core::error::{ErrorData, ErrorKind};
use ide_core::{IdeError, IdeResult};
use std::fs;
use std::path::Path;

fn already_exists(path: &Path) -> IdeError {
    IdeError::new(ErrorKind::AlreadyExists, format!("{} already exists", path.display()))
}

fn not_found(path: &Path) -> IdeError {
    IdeError::not_found(format!("{} does not exist", path.display()))
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn validate_destination(path: &Path) -> IdeResult<()> {
    #[cfg(windows)]
    {
        use std::path::Component;

        if matches!(path.components().next(), Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim()) {
            return Ok(());
        }
        // Win32 can silently strip trailing periods and spaces when resolving a path.
        for component in path.components() {
            if let Component::Normal(name) = component
                && matches!(name.as_encoded_bytes().last(), Some(b'.' | b' '))
            {
                return Err(IdeError::invalid(format!(
                    "Windows file and folder names cannot end with a period or space ({:?})",
                    name,
                )));
            }
        }
    }
    #[cfg(not(windows))]
    let _ = path;
    Ok(())
}

fn ensure_parent(path: &Path) -> IdeResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

pub(crate) fn create_file(path: &Path) -> IdeResult<()> {
    create_file_bytes(path, &[])
}

pub(crate) fn create_file_bytes(path: &Path, data: &[u8]) -> IdeResult<()> {
    use std::io::Write;
    validate_destination(path)?;
    if exists(path) {
        return Err(already_exists(path));
    }
    ensure_parent(path)?;
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(data)?;
    Ok(())
}

/// IDEA's "Toggle Read-only Attribute": read-only clears every write bit,
/// writable adds the owner's.
pub(crate) fn set_writable(path: &Path, writable: bool) -> IdeResult<()> {
    let meta = fs::metadata(path).map_err(|_| not_found(path))?;
    let mut perms = meta.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = perms.mode();
        perms.set_mode(if writable { mode | 0o200 } else { mode & !0o222 });
    }
    #[cfg(not(unix))]
    perms.set_readonly(!writable);
    fs::set_permissions(path, perms)?;
    Ok(())
}

pub(crate) fn create_dir(path: &Path) -> IdeResult<()> {
    validate_destination(path)?;
    if exists(path) {
        return Err(already_exists(path));
    }
    fs::create_dir_all(path)?;
    Ok(())
}

/// Whether `to` is the directory entry of `from` itself: both in one folder (also when one path reaches it through a
/// link or junction), under the same name, or under another case of it when the folder has no entry of exactly the
/// new name (a file system that ignores case finds `from` under it). A link and its target, or two hard links, are
/// two entries.
fn is_same_entry(from: &Path, to: &Path) -> bool {
    let (Some(dir), Some(to_dir), Some(old), Some(new)) =
        (from.parent(), to.parent(), from.file_name(), to.file_name())
    else {
        return false;
    };
    let one_folder =
        dir == to_dir || fs::canonicalize(dir).is_ok_and(|d| fs::canonicalize(to_dir).is_ok_and(|t| d == t));
    one_folder
        && (old == new
            || old.to_string_lossy().to_lowercase() == new.to_string_lossy().to_lowercase()
                && fs::read_dir(dir).is_ok_and(|mut entries| entries.all(|e| e.is_ok_and(|e| e.file_name() != new))))
}

/// Whether two paths reach one file or folder: a link and its target do.
#[cfg(unix)]
pub(crate) fn reach_same_file(a: &Path, b: &Path) -> IdeResult<bool> {
    use std::os::unix::fs::MetadataExt;
    let (a, b) = (fs::metadata(a)?, fs::metadata(b)?);
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

#[cfg(not(unix))]
pub(crate) fn reach_same_file(a: &Path, b: &Path) -> IdeResult<bool> {
    Ok(fs::canonicalize(a)? == fs::canonicalize(b)?)
}

pub(crate) fn validate_rename(from: &Path, to: &Path) -> IdeResult<()> {
    if !exists(from) {
        return Err(not_found(from));
    }
    if from == to {
        return Ok(());
    }
    validate_destination(to)?;
    // `to` also exists when it names `from` itself: a case-only rename on a case-insensitive file system, a path
    // through an alias of the folder.
    if exists(to) && !is_same_entry(from, to) {
        return Err(already_exists(to));
    }
    Ok(())
}

pub(crate) fn rename(from: &Path, to: &Path) -> IdeResult<()> {
    validate_rename(from, to)?;
    if from == to {
        return Ok(());
    }
    ensure_parent(to)?;
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            copy_recursive(from, to)?;
            remove_permanently(from)
        }
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn remove_permanently(path: &Path) -> IdeResult<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(crate) fn has_trash() -> bool {
    cfg!(not(target_os = "android"))
}

pub(crate) fn delete(path: &Path, use_trash: bool) -> IdeResult<()> {
    delete_with(path, use_trash, os_trash)
}

/// Never falls back to a permanent delete: the caller promised the user a recoverable one.
pub(crate) fn delete_with(
    path: &Path,
    use_trash: bool,
    trash: impl FnOnce(&Path) -> Result<(), String>,
) -> IdeResult<()> {
    if !exists(path) {
        return Err(not_found(path));
    }
    if use_trash {
        return trash(path).map_err(|reason| {
            tracing::warn!("cannot move {} to the trash: {reason}", path.display());
            IdeError { kind: ErrorKind::Unavailable, message: reason, data: Some(ErrorData::TrashUnavailable) }
        });
    }
    remove_permanently(path)
}

/// Moves `path` to the trash, or fails and leaves it where it is.
pub(crate) fn move_to_trash(path: &Path) -> IdeResult<()> {
    delete(path, true)
}

#[cfg(target_os = "android")]
fn os_trash(_path: &Path) -> Result<(), String> {
    Err("this system has no Trash".into())
}

#[cfg(not(target_os = "android"))]
fn os_trash(path: &Path) -> Result<(), String> {
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        // No Finder scripting: no permission prompt, no sound.
        ctx.set_delete_method(DeleteMethod::NsFileManager);
    }
    ctx.delete(path).map_err(|e| match e {
        trash::Error::Unknown { description } | trash::Error::Os { description, .. } => description,
        #[cfg(all(unix, not(target_os = "macos"), not(target_os = "ios")))]
        trash::Error::FileSystem { source, .. } => source.to_string(),
        trash::Error::TargetedRoot => "a root folder cannot be moved to the Trash".into(),
        e => e.to_string(),
    })
}

pub(crate) fn copy(from: &Path, to: &Path) -> IdeResult<()> {
    let meta = fs::symlink_metadata(from).map_err(|_| not_found(from))?;
    validate_destination(to)?;
    if exists(to) {
        return Err(already_exists(to));
    }
    if meta.is_dir() {
        let src = fs::canonicalize(from)?;
        let dst_parent = to.parent().map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
        if dst_parent.is_some_and(|p| p.starts_with(&src)) {
            return Err(IdeError::invalid(format!("cannot copy {} into itself", from.display())));
        }
    }
    ensure_parent(to)?;
    copy_recursive(from, to)
}

fn copy_recursive(from: &Path, to: &Path) -> IdeResult<()> {
    let meta = fs::symlink_metadata(from)?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        copy_symlink(from, to)
    } else if ft.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
        fs::set_permissions(to, meta.permissions())?;
        Ok(())
    } else {
        fs::copy(from, to)?;
        Ok(())
    }
}

#[cfg(unix)]
fn copy_symlink(from: &Path, to: &Path) -> IdeResult<()> {
    let target = fs::read_link(from)?;
    std::os::unix::fs::symlink(target, to)?;
    Ok(())
}

#[cfg(not(unix))]
fn copy_symlink(from: &Path, to: &Path) -> IdeResult<()> {
    if fs::metadata(from)?.is_dir() {
        copy_recursive(&fs::canonicalize(from)?, to)
    } else {
        fs::copy(from, to)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_the_trash_refuses_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("DerivedData");
        fs::create_dir_all(data.join("App-abc/Build")).unwrap();
        let refused = delete_with(&data, true, |_| Err("no trash on this volume".into())).unwrap_err();
        assert_eq!(refused.message, "no trash on this volume");
        assert_eq!(refused.data, Some(ErrorData::TrashUnavailable));
        assert!(data.join("App-abc/Build").is_dir(), "the folder was deleted after all");
        let mut trashed = None;
        delete_with(&data, true, |p| {
            trashed = Some(p.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(trashed.as_deref(), Some(data.as_path()));
        assert!(delete_with(&dir.path().join("missing"), true, |_| Ok(())).is_err());
        delete_with(&data, false, |_| panic!("a permanent delete does not ask the trash")).unwrap();
        assert!(!data.exists());
    }
}
