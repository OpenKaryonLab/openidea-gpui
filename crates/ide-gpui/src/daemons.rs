//! The Gradle daemons this app started. A daemon takes the environment of the client that starts it, so every
//! child of the app (language servers, runs) carries `KARYOFORGE_GPUI_OWNER=<app pid>`; a daemon with that value is
//! ours, one a terminal or another app started is not and stays.

const OWNER: &str = "KARYOFORGE_GPUI_OWNER";
const DAEMONS: [&str; 2] =
    ["org.gradle.launcher.daemon.bootstrap.GradleDaemon", "org.jetbrains.kotlin.daemon.KotlinCompileDaemon"];

/// Marks the environment the children inherit. Changes the environment: call before any thread starts.
pub fn mark_process() {
    // SAFETY: called from `main` before the runtime and any other thread exist.
    unsafe { std::env::set_var(OWNER, std::process::id().to_string()) };
}

/// The command names a daemon main class as a whole argument; a `grep GradleDaemon` does not.
fn is_daemon(command: &str) -> bool {
    command.split_whitespace().any(|w| DAEMONS.contains(&w.trim_matches('"')))
}

/// The daemon pids in a `ps` listing (`pid command... environment`) whose environment names `owner`.
#[cfg(unix)]
fn owned_in(listing: &str, owner: u32) -> Vec<u32> {
    let mark = format!("{OWNER}={owner}");
    listing
        .lines()
        .filter(|l| is_daemon(l) && l.split_whitespace().any(|w| w == mark))
        .filter_map(|l| l.split_whitespace().next()?.parse().ok())
        .collect()
}

#[cfg(unix)]
fn listing() -> String {
    let flags: &[&str] = if cfg!(target_os = "macos") { &["-Eww", "-x"] } else { &["ewwx"] };
    std::process::Command::new("ps")
        .args(flags)
        .args(["-o", "pid=,command="])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Stops the daemons this process started; the others are not touched. A daemon is stopped with
/// `TerminateProcess`, which runs no JVM shutdown hooks; `SIGTERM` on Unix does.
// shortcut: the environment is read as it is now, and a daemon replaces its own with its client's for a build, so
// a daemon a terminal started after the IDE, caught in the middle of an IDE build, is stopped (the user's next
// build restarts it), and a daemon of ours caught serving a terminal's build stays until its idle timeout.
#[cfg(windows)]
pub fn stop_owned() {
    let owner = std::process::id().to_string();
    // Windows environment names ignore case.
    let ours = |entry: &String| entry.split_once('=').is_some_and(|(k, v)| k.eq_ignore_ascii_case(OWNER) && v == owner);
    ide_core::process::terminate_matching(is_daemon, |environment| environment.iter().any(ours));
}

/// Stops the daemons this process started; the others are not touched.
#[cfg(unix)]
pub fn stop_owned() {
    for pid in owned_in(&listing(), std::process::id()) {
        // SAFETY: plain signal to a pid read from the process list.
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_daemons_with_our_marker_are_found() {
        let list = "11 java org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.10 HOME=/h KARYOFORGE_GPUI_OWNER=7 X=1\n\
                    12 java org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.10 KARYOFORGE_GPUI_OWNER=8\n\
                    13 java org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.10 HOME=/h\n\
                    16 grep GradleDaemon KARYOFORGE_GPUI_OWNER=7\n\
                    14 java app KARYOFORGE_GPUI_OWNER=7\n\
                    15 java org.jetbrains.kotlin.daemon.KotlinCompileDaemon KARYOFORGE_GPUI_OWNER=7\n";
        assert_eq!(owned_in(list, 7), [11, 15]);
    }
}
