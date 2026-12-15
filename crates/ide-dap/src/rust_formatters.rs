//! lldb-dap shows a Rust `Vec` as its `RawVec` fields. The toolchain ships the formatters `rust-lldb` loads
//! (`lib/rustlib/etc/lldb_lookup.py`, and `lldb_commands` before Rust 1.98): with them a `Vec<String>` reads
//! `size=2` with `[0] = "a"` rows, a `HashMap` lists its entries, and `Option`/`Result` show their variant.
//! CodeLLDB loads them itself (`sourceLanguages: ["rust"]`).
//!
//! A toolchain's formatters can call LLDB API newer than the lldb-dap at hand (Rust 1.97 needs LLDB 19's
//! `SBValue.GetSyntheticValue`): they are loaded only when every `Get…` method they call exists in that LLDB, and
//! otherwise values stay raw instead of printing Python errors.
//!
//! The commands run through the command interpreter, not `SBDebugger.HandleCommand`: that writes the result to the
//! debugger's output, and LLVM's lldb-dap on Windows ends there (0xC0000409) before it answers `launch`.

use crate::adapter::find_binary;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The lldb category the formatters register in; `type category disable Rust` shows raw values.
pub const CATEGORY: &str = "Rust";

/// The lldb-dap `initCommands` that load the formatters of the toolchain cargo builds with (`+toolchain` as cargo's
/// first argument, else the one `rustc` in `cwd` resolves to), or nothing when it ships none.
pub async fn init_commands(cwd: &Path, toolchain: Option<&str>) -> Option<Vec<String>> {
    let rustc = find_binary("cargo", cwd)
        .and_then(|cargo| Some(cargo.parent()?.join(if cfg!(windows) { "rustc.exe" } else { "rustc" })))
        .filter(|p| p.is_file())
        .or_else(|| find_binary("rustc", cwd))?;
    let etc = sysroot(&rustc, toolchain, cwd, Duration::from_secs(10)).await?.join("lib/rustlib/etc");
    commands(&etc)
}

/// `rustc --print sysroot`, given up after `timeout`.
async fn sysroot(rustc: &Path, toolchain: Option<&str>, cwd: &Path, timeout: Duration) -> Option<PathBuf> {
    let mut command = tokio::process::Command::new(rustc);
    command
        .args(toolchain)
        .args(["--print", "sysroot"])
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    ide_core::process::prepare(command.as_std_mut());
    let out = tokio::time::timeout(timeout, command.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

/// The commands for the formatter files in `etc`, as one guarded `script` line.
fn commands(etc: &Path) -> Option<Vec<String>> {
    let lookup = etc.join("lldb_lookup.py");
    let lookup_text = std::fs::read_to_string(&lookup).ok()?;
    let providers = std::fs::read_to_string(etc.join("lldb_providers.py")).unwrap_or_default();
    let mut lldb = vec![format!("command script import \"{}\"", lookup.display())];
    let source = etc.join("lldb_commands");
    if source.is_file() {
        lldb.push(format!("command source -s 1 \"{}\"", source.display()));
    }
    let calls = api_calls(&format!("{lookup_text}\n{providers}"));
    // A failed command prints its error; each statement's value is `None`, so `script` echoes nothing else.
    let run: Vec<String> = lldb
        .iter()
        .map(|c| {
            format!(
                "None if ci.HandleCommand({}, r) != lldb.eReturnStatusFailed else print(r.GetError(), end='')",
                py_string(c)
            )
        })
        .collect();
    let line = format!(
        "script if all(any(hasattr(getattr(lldb, c), n) for c in dir(lldb) if c.startswith('SB')) for n in [{}]): \
         ci = lldb.debugger.GetCommandInterpreter(); r = lldb.SBCommandReturnObject(); {}",
        calls.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", "),
        run.join("; ")
    );
    Some(vec![line])
}

/// The `Get…` methods the formatter scripts call (`.GetSyntheticValue(`).
fn api_calls(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text
        .match_indices(".Get")
        .filter_map(|(i, _)| {
            let name: String = text[i + 1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            text[i + 1 + name.len()..].starts_with('(').then_some(name)
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn py_string(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `rustc` is readied like every child (on Windows: no console window): it gets the environment overlay.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_sysroot_probe_runs_prepared() {
        use std::os::unix::fs::PermissionsExt;
        ide_core::process::set_env_overlay(vec![("OPENIDEA_TEST_PREPARED".into(), Some("yes".into()))]);
        let dir = tempfile::tempdir().unwrap();
        let rustc = dir.path().join("rustc");
        std::fs::write(&rustc, "#!/bin/sh\necho \"/prepared=$OPENIDEA_TEST_PREPARED\"\n").unwrap();
        std::fs::set_permissions(&rustc, std::fs::Permissions::from_mode(0o755)).unwrap();
        let found = sysroot(&rustc, None, dir.path(), Duration::from_secs(10)).await;
        assert_eq!(found, Some(PathBuf::from("/prepared=yes")));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_probe_that_stalls_is_stopped_when_it_is_given_up() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (rustc, pid) = (dir.path().join("rustc"), dir.path().join("pid"));
        std::fs::write(&rustc, format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n", pid.display())).unwrap();
        std::fs::set_permissions(&rustc, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(sysroot(&rustc, None, dir.path(), Duration::from_millis(500)).await, None);
        let pid = std::fs::read_to_string(&pid).unwrap().trim().to_owned();
        let alive = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|s| s.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with('Z')))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while alive() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let stopped = !alive();
        if !stopped {
            let _ = std::process::Command::new("kill").arg(&pid).status();
        }
        assert!(stopped, "the probe {pid} still runs");
    }

    #[test]
    fn the_scripts_calls_are_listed_once() {
        let text = "x = v.GetSyntheticValue()\ny = v.GetSyntheticValue().GetValueAsAddress()\nself.GetFoo\n";
        assert_eq!(api_calls(text), ["GetSyntheticValue", "GetValueAsAddress"]);
    }

    /// A Windows path reaches Python with its backslashes, and a quote in it does not end the string.
    #[test]
    fn a_python_string_escapes_backslashes_and_quotes() {
        assert_eq!(
            py_string(r#"command script import "C:\it's\lldb_lookup.py""#),
            r#"'command script import "C:\\it\'s\\lldb_lookup.py"'"#
        );
    }

    /// The statement that runs `command` in the generated line.
    fn runs(command: &str) -> String {
        format!(
            "None if ci.HandleCommand({}, r) != lldb.eReturnStatusFailed else print(r.GetError(), end='')",
            py_string(command)
        )
    }

    #[test]
    fn one_guarded_line_imports_the_lookup_and_sources_the_old_commands() {
        let etc = std::env::temp_dir().join(format!("rust-formatters-{}", std::process::id()));
        std::fs::create_dir_all(&etc).unwrap();
        assert!(commands(&etc).is_none(), "no formatters, no commands");
        std::fs::write(etc.join("lldb_lookup.py"), "def f(v):\n    return v.GetSyntheticValue()\n").unwrap();
        let line = commands(&etc).unwrap().remove(0);
        assert!(line.starts_with("script if all("), "{line}");
        assert!(line.contains("for n in ['GetSyntheticValue']"), "{line}");
        let import = runs(&format!("command script import \"{}\"", etc.join("lldb_lookup.py").display()));
        assert!(line.ends_with(&import), "{line}");
        std::fs::write(etc.join("lldb_commands"), "type synthetic add -l lldb_lookup.synthetic_lookup -x \".*\"\n")
            .unwrap();
        let line = commands(&etc).unwrap().remove(0);
        let source = runs(&format!("command source -s 1 \"{}\"", etc.join("lldb_commands").display()));
        assert!(line.contains(&format!("{import}; {source}")), "{line}");
        std::fs::remove_dir_all(&etc).ok();
    }

    /// LLVM's lldb-dap on Windows ends while it runs `initCommands` when a script calls `SBDebugger.HandleCommand`.
    #[test]
    fn the_line_runs_its_commands_through_the_interpreter() {
        let etc = std::env::temp_dir().join(format!("rust-formatters-interpreter-{}", std::process::id()));
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::write(etc.join("lldb_lookup.py"), "def f(v):\n    return v.GetSyntheticValue()\n").unwrap();
        let line = commands(&etc).unwrap().remove(0);
        std::fs::remove_dir_all(&etc).ok();
        assert!(!line.contains("lldb.debugger.HandleCommand("), "{line}");
        assert!(
            line.contains(
                "): ci = lldb.debugger.GetCommandInterpreter(); r = lldb.SBCommandReturnObject(); None if ci."
            ),
            "{line}"
        );
    }
}
