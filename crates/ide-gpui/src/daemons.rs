//! The Gradle daemons this app started. A daemon takes the environment of the client that starts it, so every
//! child of the app (language servers, runs) carries `OPENIDEA_GPUI_OWNER=<app pid>`; a daemon with that value is
//! ours, one a terminal or another app started is not and stays.

const OWNER: &str = "OPENIDEA_GPUI_OWNER";
const DAEMONS: [&str; 2] = ["GradleDaemon", "KotlinCompileDaemon"];

/// Marks the environment the children inherit. Changes the environment: call before any thread starts.
pub fn mark_process() {
    // SAFETY: called from `main` before the runtime and any other thread exist.
    unsafe { std::env::set_var(OWNER, std::process::id().to_string()) };
}

fn is_daemon(command: &str) -> bool {
    DAEMONS.iter().any(|d| command.contains(d))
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

/// Stops the daemons this process started; the others are not touched.
#[cfg(windows)]
pub fn stop_owned() {
    let owner = std::process::id().to_string();
    // Windows environment names ignore case.
    let ours = |entry: &String| entry.split_once('=').is_some_and(|(k, v)| k.eq_ignore_ascii_case(OWNER) && v == owner);
    ide_core::process::terminate_matching(|p| is_daemon(&p.command_line) && p.environment.iter().any(ours));
}

/// Stops the daemons this process started; the others are not touched.
#[cfg(unix)]
pub fn stop_owned() {
    for pid in owned_in(&listing(), std::process::id()) {
        // SAFETY: plain signal to a pid read from the process list.
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_daemons_with_our_marker_are_found() {
        let list = "11 java org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.10 HOME=/h OPENIDEA_GPUI_OWNER=7 X=1\n\
                    12 java GradleDaemon 8.10 OPENIDEA_GPUI_OWNER=8\n\
                    13 java GradleDaemon 8.10 HOME=/h\n\
                    14 java app OPENIDEA_GPUI_OWNER=7\n\
                    15 java KotlinCompileDaemon OPENIDEA_GPUI_OWNER=7\n";
        assert_eq!(owned_in(list, 7), [11, 15]);
    }
}
