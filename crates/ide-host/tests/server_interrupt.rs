//! `openidea-server` started by a script in the background (`openidea-server … &`) still answers Ctrl+C.

#![cfg(unix)]

use rustix::process::Signal;
use std::io::{BufRead as _, BufReader};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn a_server_started_with_interrupts_ignored_still_ends_on_one() {
    let home = tempfile::tempdir().unwrap();
    // A shell without job control starts `… &` with SIGINT and SIGQUIT ignored, as this one does by hand.
    let mut server = Command::new("sh")
        .args(["-c", "trap '' INT QUIT; echo ignored; exec \"$0\" --stdio", env!("CARGO_BIN_EXE_openidea-server")])
        .env("OPENIDEA_SERVER_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // An interrupt before the trap would end the shell itself.
    let mut line = String::new();
    BufReader::new(server.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line, "ignored\n");
    let end = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = server.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > end {
            server.kill().unwrap();
            server.wait().unwrap();
            panic!("the server ignores Ctrl+C");
        }
        // Sent again: the first one may come while the shell still ignores it.
        let _ = rustix::process::kill_process(rustix::process::Pid::from_child(&server), Signal::INT);
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.signal(), Some(Signal::INT.as_raw()));
}
