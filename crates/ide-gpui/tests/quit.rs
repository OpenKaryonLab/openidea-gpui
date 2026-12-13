//! Quitting stops what the app started: the language servers are gone when the shutdown returns, and the Gradle
//! daemons the app started are stopped, not those of the user.

mod common;

use common::rig_fake_with;
use gpui_kit::TestAppContext;

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill").args(["-0", pid]).output().is_ok_and(|o| o.status.success())
}

#[gpui_kit::test]
fn quitting_waits_until_the_language_server_is_gone(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake_with(cx, &[("a.fk", b"fn alpha() {}\n")], |_| {});
    std::fs::write(log.with_extension("log.slow"), "").unwrap();
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let pidfile = log.with_extension("log.pid");
    rig.until("the server", |_| pidfile.exists() && std::fs::read_to_string(&pidfile).is_ok_and(|p| !p.is_empty()));
    let pid = std::fs::read_to_string(&pidfile).unwrap();
    assert!(alive(&pid));

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        futures::executor::block_on(backend.shutdown());
        done.send(()).unwrap();
    });
    rig.until("the shutdown", |_| finished.try_recv().is_ok());
    assert!(!alive(&pid), "the server {pid} outlived the shutdown");
}

/// The test binary asked to run only this test, which sleeps: its name puts "GradleDaemon" in the command line.
#[test]
#[ignore = "the body of a fake daemon process"]
#[allow(non_snake_case)]
fn GradleDaemon_sleeps() {
    std::thread::sleep(std::time::Duration::from_secs(300));
}

/// A process that looks like a Gradle daemon to `ps`; `owner` is what its environment says started it.
fn fake_daemon(owner: Option<u32>) -> std::process::Child {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "GradleDaemon_sleeps"]).env_remove("OPENIDEA_GPUI_OWNER");
    if let Some(owner) = owner {
        command.env("OPENIDEA_GPUI_OWNER", owner.to_string());
    }
    command.stdout(std::process::Stdio::null()).spawn().unwrap()
}

fn gone(child: &mut std::process::Child) -> bool {
    std::thread::sleep(std::time::Duration::from_millis(300));
    child.try_wait().unwrap().is_some()
}

#[gpui_kit::test]
fn quitting_stops_only_the_gradle_daemons_the_app_started(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake_with(cx, &[], |project| {
        std::fs::write(project.join("settings.gradle.kts"), "").unwrap();
        let script = project.join("gradlew");
        std::fs::write(&script, "#!/bin/sh\necho \"$@\" > stopped\n").unwrap();
        common::make_executable(&script);
    });
    let (mut ours, mut foreign) = (fake_daemon(Some(std::process::id())), fake_daemon(None));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        futures::executor::block_on(backend.shutdown());
        done.send(()).unwrap();
    });
    rig.until("the shutdown", |_| finished.try_recv().is_ok());
    assert!(gone(&mut ours), "the daemon the app started is still running");
    assert!(!gone(&mut foreign), "a daemon the app did not start was stopped");
    assert!(!rig.project().join("stopped").exists(), "gradlew --stop reaches every daemon of the user");
    foreign.kill().ok();
    foreign.wait().ok();
}

#[gpui_kit::test]
fn closing_a_project_window_stops_the_daemons_its_servers_started(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake_with(cx, &[], |_| {});
    let (mut ours, mut foreign) = (fake_daemon(Some(std::process::id())), fake_daemon(None));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| backend.close_window(cx));
    rig.until("the daemon", |_| gone(&mut ours));
    assert!(!gone(&mut foreign), "a daemon the app did not start was stopped");
    foreign.kill().ok();
    foreign.wait().ok();
}
