//! Paths of a project that may be on another machine. `Path` reads them by the rules of the machine this program
//! runs on, so on macOS and Linux `C:/src` of a Windows host is a relative path, and on Windows `/srv` of a Linux
//! host is not an absolute one. The style of a path here is that of a path known to be of the same host: the
//! project's folder, or a file in it.

use std::path::{Path, PathBuf};

/// Whether `on`, an absolute path, is of a Windows machine: it starts at a drive or, seen from Windows, a share.
pub fn is_windows(on: &Path) -> bool {
    let on = on.to_string_lossy();
    drive(&on) || share(&on)
}

fn drive(path: &str) -> bool {
    matches!(path.as_bytes(), [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic())
}

fn share(path: &str) -> bool {
    path.starts_with(r"\\") || cfg!(windows) && path.starts_with("//")
}

/// Whether `path` is absolute on the machine of `on`.
pub fn is_absolute(path: impl AsRef<Path>, on: &Path) -> bool {
    let path = path.as_ref();
    if is_windows(on) {
        is_windows(path)
    } else if on.to_string_lossy().starts_with('/') {
        path.to_string_lossy().starts_with('/')
    } else {
        path.is_absolute()
    }
}

/// Whether `path` is absolute on some machine, for a path whose host is not known where it is read.
pub fn is_absolute_anywhere(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    is_absolute(path, path)
}

/// `path` as seen from the folder `base` of the same machine.
pub fn join(base: &Path, path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    if is_absolute(path, base) { path.to_path_buf() } else { base.join(path) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_absolute_by_the_rules_of_its_host() {
        let windows = Path::new("C:/src/app");
        for path in ["C:/src/app/a.rs", r"D:\x", "c:/", r"\\server\share\a"] {
            assert!(is_absolute(path, windows), "{path}");
        }
        for path in ["a.rs", "src/a.rs", "", "C:", "C:a.rs", "./a", "ab:/c"] {
            assert!(!is_absolute(path, windows), "{path:?}");
        }
        let linux = Path::new("/srv/app");
        assert!(is_absolute("/srv/a.rs", linux));
        // A folder can have this name there.
        for path in ["C:/src", "a.rs", ""] {
            assert!(!is_absolute(path, linux), "{path:?}");
        }
    }

    #[test]
    fn a_path_of_an_unknown_host_is_absolute_by_its_own_look() {
        for path in ["/srv", "C:/src", r"c:\src", r"\\server\share"] {
            assert!(is_absolute_anywhere(path), "{path}");
        }
        for path in ["", "src", "./src", "C:", "C:src", "jdt://contents/A.class"] {
            assert!(!is_absolute_anywhere(path), "{path:?}");
        }
    }

    #[test]
    fn an_absolute_path_is_not_joined_onto_the_folder() {
        let windows = Path::new("C:/src/app");
        assert_eq!(join(windows, "web/a.ts"), Path::new("C:/src/app/web/a.ts"));
        assert_eq!(join(windows, "C:/src/app/web"), Path::new("C:/src/app/web"));
        assert_eq!(join(windows, "D:/other"), Path::new("D:/other"));
        let linux = Path::new("/srv/app");
        assert_eq!(join(linux, "/etc/hosts"), Path::new("/etc/hosts"));
        assert_eq!(join(linux, "web"), Path::new("/srv/app/web"));
    }

    #[test]
    fn a_path_of_this_machine_keeps_its_meaning() {
        let here = std::env::current_dir().unwrap();
        assert!(is_absolute(&here, &here));
        assert!(!is_absolute("src", &here));
        assert_eq!(join(&here, "src"), here.join("src"));
    }
}
