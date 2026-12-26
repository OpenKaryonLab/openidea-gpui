use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes `text` to `path` as an executable script, for tests that run it at once. A child writes
/// it: while this process holds a write descriptor, a fork on another thread inherits it until
/// that child's exec, and starting the script meanwhile fails with "Text file busy".
#[doc(hidden)]
pub fn write_executable_script(path: &Path, text: impl AsRef<[u8]>) {
    let mut child = Command::new("sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("sh to write a script");
    child.stdin.take().unwrap().write_all(text.as_ref()).unwrap();
    assert!(child.wait().unwrap().success(), "writing {}", path.display());
}

/// Makes the script a test has just written at `path` executable, and safe to run at once: a copy
/// that this process never had open takes its place (see [`write_executable_script`]).
#[doc(hidden)]
pub fn make_executable(path: &Path) {
    if cfg!(not(unix)) {
        return; // Windows has no such bit.
    }
    let status = Command::new("sh")
        .args(["-c", r#"cp "$1" "$1.new~" && chmod 755 "$1.new~" && mv -f "$1.new~" "$1""#, "sh"])
        .arg(path)
        .status()
        .expect("sh to copy a script");
    assert!(status.success(), "making {} executable", path.display());
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A descriptor that writes the script, as a fork on another thread holds it, does not keep it from running.
    #[test]
    fn a_script_runs_while_its_first_writer_is_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tool");
        let mut writer = std::fs::File::create(&path).unwrap();
        writer.write_all(b"#!/bin/sh\nexit 7\n").unwrap();
        make_executable(&path);
        assert_eq!(Command::new(&path).status().unwrap().code(), Some(7));
        drop(writer);
    }
}
