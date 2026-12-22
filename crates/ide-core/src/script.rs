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
