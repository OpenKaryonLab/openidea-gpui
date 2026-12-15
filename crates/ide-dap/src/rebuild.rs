//! A debug launch that builds with cargo rewrites the program's executable. When that program is
//! still running (from Run or a terminal), lldb-dap can hang on the replaced binary, so the IDE
//! finds those processes first and asks to stop them.

use crate::LaunchConfig;
use crate::adapter::find_binary;
use crate::attach::{RawProcess, list_processes};
use ide_core::{IdeError, IdeResult};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A running process of the executable a launch is about to build or start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningDebuggee {
    pub pid: u32,
    pub exe: PathBuf,
    pub command_line: String,
}

/// What `cargo <args>` builds and runs, from the arguments a launch's `cargo` entry carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CargoTarget {
    pub package: Option<String>,
    pub kind: &'static str,
    pub name: Option<String>,
    pub profile: String,
    /// `--target-dir`, relative to the launch's folder when not absolute.
    pub target_dir: Option<String>,
    /// `--target <triple>`: the output goes to `<target-dir>/<triple>/<profile>`.
    pub triple: Option<String>,
    /// `--manifest-path`, which `cargo metadata` needs too.
    pub manifest: Option<String>,
}

pub fn cargo_target(args: &[String]) -> CargoTarget {
    let value = |flag: &str| {
        args.iter().enumerate().find_map(|(i, a)| match a.strip_prefix(flag) {
            Some("") => args.get(i + 1).cloned(),
            Some(rest) => rest.strip_prefix('=').map(str::to_owned),
            None => None,
        })
    };
    let (kind, name) = match (value("--bin"), value("--example")) {
        (Some(name), _) => ("bin", Some(name)),
        (None, Some(name)) => ("example", Some(name)),
        (None, None) => ("bin", None),
    };
    let profile = match value("--profile") {
        Some(p) => p,
        None if args.iter().any(|a| a == "--release" || a == "-r") => "release".into(),
        None => "dev".into(),
    };
    CargoTarget {
        package: value("-p").or_else(|| value("--package")),
        kind,
        name,
        profile,
        target_dir: value("--target-dir"),
        triple: value("--target"),
        manifest: value("--manifest-path"),
    }
}

/// The executables `target` produces, from `cargo metadata --no-deps --format-version 1` run in `cwd`.
pub fn executables(metadata: &Value, cwd: &Path, target: &CargoTarget) -> Vec<PathBuf> {
    let Some(dir) = target
        .target_dir
        .as_deref()
        .or_else(|| metadata.get("target_directory").and_then(Value::as_str))
        .map(|d| cwd.join(d))
    else {
        return Vec::new();
    };
    let profile_dir = match target.profile.as_str() {
        "dev" | "test" => "debug",
        "bench" => "release",
        other => other,
    };
    let mut out_dir = dir;
    out_dir.extend(target.triple.as_deref());
    out_dir.push(profile_dir);
    if target.kind == "example" {
        out_dir.push("examples");
    }
    let packages = metadata.get("packages").and_then(Value::as_array).cloned().unwrap_or_default();
    let manifest_dir = |p: &Value| {
        p.get("manifest_path").and_then(Value::as_str).and_then(|m| Path::new(m).parent().map(Path::to_path_buf))
    };
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let chosen: Vec<&Value> = match &target.package {
        Some(name) => packages.iter().filter(|p| p.get("name").and_then(Value::as_str) == Some(name)).collect(),
        // In a member's folder cargo builds that member; at a virtual workspace's root, every member.
        None => {
            let here: Vec<&Value> =
                packages.iter().filter(|p| manifest_dir(p).as_deref() == Some(cwd.as_path())).collect();
            if here.is_empty() { packages.iter().collect() } else { here }
        }
    };
    let mut names: Vec<String> = match &target.name {
        Some(name) => vec![name.clone()],
        None => chosen
            .iter()
            .flat_map(|p| p.get("targets").and_then(Value::as_array).cloned().unwrap_or_default())
            .filter(|t| t.get("kind").and_then(Value::as_array).is_some_and(|k| k.iter().any(|k| k == target.kind)))
            .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect(),
    };
    names.dedup();
    names.into_iter().map(|n| out_dir.join(format!("{n}{}", std::env::consts::EXE_SUFFIX))).collect()
}

/// The processes in `processes` that run one of `executables` (also after the file was replaced, which
/// Linux reports as `<path> (deleted)`).
pub fn matching(processes: &[RawProcess], executables: &[PathBuf]) -> Vec<RunningDebuggee> {
    let same = |exe: &str, path: &Path| {
        let exe = exe.strip_suffix(" (deleted)").unwrap_or(exe);
        Path::new(exe) == path || std::fs::canonicalize(path).is_ok_and(|p| p == Path::new(exe))
    };
    processes
        .iter()
        .filter_map(|p| {
            let path = executables.iter().find(|e| same(&p.exe, e))?;
            Some(RunningDebuggee { pid: p.pid, exe: path.clone(), command_line: p.args.clone() })
        })
        .collect()
}

fn builds_tests(args: &[Value]) -> bool {
    let mut args = args.iter().filter_map(Value::as_str).skip_while(|a| a.starts_with('+'));
    args.next() == Some("test")
}

/// The pids in `running` that still run their executable in `processes` (a pid may have been reused since).
pub fn still_running(processes: &[RawProcess], running: &[RunningDebuggee]) -> Vec<u32> {
    running
        .iter()
        .filter(|d| matching(processes, std::slice::from_ref(&d.exe)).iter().any(|m| m.pid == d.pid))
        .map(|d| d.pid)
        .collect()
}

/// `running` without the processes that ended or whose pid now belongs to another program.
pub async fn recheck(running: Vec<RunningDebuggee>) -> IdeResult<Vec<u32>> {
    tokio::task::spawn_blocking(move || Ok(still_running(&list_processes()?, &running)))
        .await
        .map_err(|e| IdeError::internal(e.to_string()))?
}

/// The running processes of the program `launch` builds (a `cargo` entry) or starts (`program`).
pub async fn running_debuggees(launch: &LaunchConfig) -> IdeResult<Vec<RunningDebuggee>> {
    let cwd: PathBuf = launch.cwd.as_ref().map(|c| c.0.clone()).unwrap_or_else(|| PathBuf::from("."));
    let extra: Value = launch.extra_json.as_deref().and_then(|e| serde_json::from_str(e).ok()).unwrap_or_default();
    let executables = match extra.get("cargo").and_then(|c| c.get("args")).and_then(Value::as_array) {
        // `cargo test --no-run` builds test binaries with hashed names nobody runs by hand.
        Some(args) if builds_tests(args) => return Ok(Vec::new()),
        Some(args) => {
            let args: Vec<String> = args.iter().filter_map(Value::as_str).map(str::to_owned).collect();
            let target = cargo_target(&args);
            let metadata = cargo_metadata(&cwd, target.manifest.as_deref()).await?;
            executables(&metadata, &cwd, &target)
        }
        None => match &launch.program {
            Some(program) if launch.request == "launch" => vec![cwd.join(program)],
            _ => return Ok(Vec::new()),
        },
    };
    if executables.is_empty() {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || Ok(matching(&list_processes()?, &executables)))
        .await
        .map_err(|e| IdeError::internal(e.to_string()))?
}

async fn cargo_metadata(cwd: &Path, manifest: Option<&str>) -> IdeResult<Value> {
    let cargo = find_binary("cargo", cwd).ok_or_else(|| IdeError::unavailable("`cargo` not found on PATH"))?;
    run_metadata(&cargo, cwd, manifest).await
}

async fn run_metadata(cargo: &Path, cwd: &Path, manifest: Option<&str>) -> IdeResult<Value> {
    let mut command = tokio::process::Command::new(cargo);
    command
        .args(["metadata", "--no-deps", "--format-version", "1", "--offline"])
        .args(manifest.map(|m| ["--manifest-path", m]).into_iter().flatten())
        .current_dir(cwd)
        .stdin(std::process::Stdio::null());
    ide_core::process::prepare(command.as_std_mut());
    let out =
        command.output().await.map_err(|e| IdeError::unavailable(format!("failed to run cargo metadata: {e}")))?;
    if !out.status.success() {
        return Err(IdeError::invalid(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or_default()
        )));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| IdeError::internal(format!("cargo metadata: {e}")))
}

/// Ends `pids` (`SIGTERM`, then `SIGKILL` after `grace`) and waits until they are gone.
pub async fn stop_debuggees(pids: Vec<u32>, grace: Duration) -> IdeResult<()> {
    tokio::task::spawn_blocking(move || {
        #[cfg(unix)]
        for &pid in &pids {
            if let Ok(pid) = libc::pid_t::try_from(pid) {
                // SAFETY: plain syscall on a process id we just listed.
                unsafe { libc::kill(pid, libc::SIGTERM) };
            }
        }
        let until = Instant::now() + grace;
        let mut killed = false;
        loop {
            let alive: Vec<u32> = pids.iter().copied().filter(|&p| running(p)).collect();
            if alive.is_empty() {
                return Ok(());
            }
            if Instant::now() >= until {
                if killed {
                    return Err(IdeError::unavailable(format!("process {} did not stop", alive[0])));
                }
                for pid in alive {
                    ide_core::process::kill_tree_of(pid);
                    #[cfg(unix)]
                    if let Ok(pid) = libc::pid_t::try_from(pid) {
                        // SAFETY: as above.
                        unsafe { libc::kill(pid, libc::SIGKILL) };
                    }
                }
                killed = true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    })
    .await
    .map_err(|e| IdeError::internal(e.to_string()))?
}

/// Alive and not a zombie.
fn running(pid: u32) -> bool {
    ide_core::process::process_alive(pid) && !zombie(pid)
}

/// A process that exited and waits for its parent (a Run process exits before Run reaps it). Windows has none.
fn zombie(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        return stat.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with('Z'));
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    if let Ok(out) = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output() {
        return String::from_utf8_lossy(&out.stdout).trim_start().starts_with('Z');
    }
    let _ = pid;
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    /// `cargo metadata` is readied like every child (on Windows: no console window): it gets the environment overlay.
    #[cfg(unix)]
    #[tokio::test]
    async fn cargo_metadata_runs_prepared() {
        use std::os::unix::fs::PermissionsExt;
        ide_core::process::set_env_overlay(vec![("OPENIDEA_TEST_PREPARED".into(), Some("yes".into()))]);
        let dir = tempfile::tempdir().unwrap();
        let cargo = dir.path().join("cargo");
        std::fs::write(&cargo, "#!/bin/sh\necho \"{\\\"prepared\\\": \\\"$OPENIDEA_TEST_PREPARED\\\"}\"\n").unwrap();
        std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(run_metadata(&cargo, dir.path(), None).await.unwrap(), json!({"prepared": "yes"}));
    }

    #[test]
    fn reads_the_target_from_cargo_arguments() {
        assert_eq!(
            cargo_target(&args(&["build", "-p", "app", "--bin", "srv", "--release"])),
            CargoTarget {
                package: Some("app".into()),
                kind: "bin",
                name: Some("srv".into()),
                profile: "release".into(),
                ..CargoTarget::default()
            }
        );
        let t = cargo_target(&args(&["build", "--example=demo", "--profile", "fast"]));
        assert_eq!((t.kind, t.name.as_deref(), t.profile.as_str()), ("example", Some("demo"), "fast"));
        assert_eq!(cargo_target(&args(&["build"])).profile, "dev");
    }

    fn metadata() -> Value {
        json!({
            "target_directory": "/w/target",
            "packages": [
                { "name": "app", "manifest_path": "/w/app/Cargo.toml", "targets": [
                    { "name": "app", "kind": ["bin"] }, { "name": "app", "kind": ["lib"] }, { "name": "demo", "kind": ["example"] }
                ]},
                { "name": "tool", "manifest_path": "/w/tool/Cargo.toml", "targets": [ { "name": "tool", "kind": ["bin"] } ]}
            ]
        })
    }

    #[test]
    fn finds_the_executables_a_build_writes() {
        let exe = |p: &str| PathBuf::from(format!("{p}{}", std::env::consts::EXE_SUFFIX));
        let m = metadata();
        assert_eq!(
            executables(&m, Path::new("/w/app"), &cargo_target(&args(&["build"]))),
            [exe("/w/target/debug/app")]
        );
        assert_eq!(
            executables(&m, Path::new("/w"), &cargo_target(&args(&["build"]))),
            [exe("/w/target/debug/app"), exe("/w/target/debug/tool")]
        );
        assert_eq!(
            executables(&m, Path::new("/w"), &cargo_target(&args(&["build", "-p", "tool", "--release"]))),
            [exe("/w/target/release/tool")]
        );
        assert_eq!(
            executables(&m, Path::new("/w/app"), &cargo_target(&args(&["build", "--example", "demo"]))),
            [exe("/w/target/debug/examples/demo")]
        );
    }

    #[test]
    fn the_output_follows_the_launch_s_target_dir_and_triple() {
        let exe = |p: &str| PathBuf::from(format!("{p}{}", std::env::consts::EXE_SUFFIX));
        let m = metadata();
        let target = cargo_target(&args(&["run", "--target-dir", "/tmp/app-build", "--bin", "app"]));
        assert_eq!(executables(&m, Path::new("/w/app"), &target), [exe("/tmp/app-build/debug/app")]);
        let target = cargo_target(&args(&["build", "--target-dir=out", "--target", "x86_64-unknown-linux-musl", "-r"]));
        assert_eq!(
            executables(&m, Path::new("/w/app"), &target),
            [exe("/w/app/out/x86_64-unknown-linux-musl/release/app")]
        );
        let target = cargo_target(&args(&["build", "--manifest-path", "app/Cargo.toml", "--target=wasm32-wasip1"]));
        assert_eq!(target.manifest.as_deref(), Some("app/Cargo.toml"));
        assert_eq!(executables(&m, Path::new("/w/app"), &target), [exe("/w/target/wasm32-wasip1/debug/app")]);
    }

    #[test]
    #[cfg(unix)]
    fn a_member_folder_behind_a_symlink_is_still_the_cwd() {
        let dir = std::env::temp_dir().join(format!("rebuild-link-{}", std::process::id()));
        let real = dir.join("real/app");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let real = std::fs::canonicalize(&real).unwrap();
        let m = json!({
            "target_directory": "/w/target",
            "packages": [
                { "name": "app", "manifest_path": real.join("Cargo.toml"), "targets": [ { "name": "app", "kind": ["bin"] } ] },
                { "name": "tool", "manifest_path": "/w/tool/Cargo.toml", "targets": [ { "name": "tool", "kind": ["bin"] } ] }
            ]
        });
        let found = executables(&m, &dir.join("link/app"), &cargo_target(&args(&["build"])));
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn a_test_build_behind_a_toolchain_is_recognised() {
        let a = |a: &[&str]| a.iter().map(|s| json!(s)).collect::<Vec<_>>();
        assert!(builds_tests(&a(&["+nightly", "test", "--no-run"])));
        assert!(builds_tests(&a(&["test", "--no-run"])));
        assert!(!builds_tests(&a(&["+nightly", "build"])));
    }

    #[test]
    fn only_a_process_that_still_runs_the_binary_is_stopped() {
        let p = |pid, exe: &str| RawProcess { pid, exe: exe.into(), args: String::new() };
        let d = |pid, exe: &str| RunningDebuggee { pid, exe: exe.into(), command_line: String::new() };
        let running = [d(1, "/w/target/debug/app"), d(2, "/w/target/debug/app")];
        let now = [p(1, "/usr/bin/other"), p(2, "/w/target/debug/app")];
        assert_eq!(still_running(&now, &running), [2]);
    }

    #[test]
    fn matches_running_and_replaced_executables() {
        let p = |pid, exe: &str| RawProcess { pid, exe: exe.into(), args: format!("{exe} --x") };
        let found = matching(
            &[p(1, "/w/target/debug/app"), p(2, "/w/target/debug/app (deleted)"), p(3, "/usr/bin/app")],
            &[PathBuf::from("/w/target/debug/app")],
        );
        assert_eq!(found.iter().map(|d| d.pid).collect::<Vec<_>>(), [1, 2]);
    }
}
