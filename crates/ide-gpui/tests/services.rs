//! The Services tool window against the local Docker daemon: containers and a Compose project list, a log streams,
//! Stop and Start work and the list follows. Skipped (passes) when no daemon answers or it does not run Linux containers.

mod common;

use common::rig_with;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::services::ServicesPanel;
use ide_gpui::workspace::ToolId;
use std::process::Command;

const SOLO: &str = "openidea-svc-test-solo";
const PROJECT: &str = "openidea-svc-test";

fn docker(args: &[&str]) -> bool {
    Command::new("docker").args(args).output().is_ok_and(|o| o.status.success())
}

/// Whether a daemon answers that can run busybox, which is a Linux image; says why when not.
fn linux_containers() -> bool {
    let os = Command::new("docker").args(["info", "--format", "{{.OSType}}"]).output();
    let os = os.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    match os.as_deref() {
        Some("linux") => return true,
        Some(_) => common::skipped("the Docker daemon runs Windows containers, and busybox is a Linux image"),
        None => eprintln!("no Docker daemon: skipped"),
    }
    false
}

/// Removes what the test started, also when it fails.
struct Cleanup(std::path::PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        docker(&["rm", "-f", SOLO]);
        let file = self.0.join("compose.yaml");
        docker(&["compose", "-p", PROJECT, "-f", file.to_str().unwrap(), "down", "-t", "0"]);
    }
}

fn click(rig: &mut common::Rig, selector: String) {
    let selector: &'static str = Box::leak(selector.into_boxed_str());
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

fn state(panel: &Entity<ServicesPanel>, cx: &mut gpui_kit::VisualTestContext, name: &str) -> Option<String> {
    panel.read_with(cx, |p, _| p.container_named(name).map(|c| c.state.clone()))
}

#[gpui_kit::test]
fn containers_and_compose_services_list_logs_stream_and_stop_and_start_work(cx: &mut TestAppContext) {
    if !linux_containers() {
        return;
    }
    let loop_cmd = "i=0; while true; do echo tick $i; i=$((i+1)); sleep 0.2; done";
    let mut rig = rig_with(
        cx,
        &[(
            "compose.yaml",
            format!("services:\n  web:\n    image: busybox\n    command: [\"sh\", \"-c\", \"{loop_cmd}\"]\n")
                .as_bytes(),
        )],
    );
    let _cleanup = Cleanup(rig.project());
    docker(&["rm", "-f", SOLO]);
    assert!(docker(&["run", "-d", "--name", SOLO, "busybox", "sh", "-c", loop_cmd]), "docker run");
    let file = rig.project().join("compose.yaml");
    assert!(docker(&["compose", "-p", PROJECT, "-f", file.to_str().unwrap(), "up", "-d"]), "compose up");
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Services, window, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.services_panel());

    // The list: the single container, and the compose project › service › container.
    let p = panel.clone();
    rig.until("the containers", |cx| {
        p.read_with(cx, |p, _| {
            p.container_named(SOLO).is_some()
                && p.containers().iter().any(|c| c.compose_project.as_deref() == Some(PROJECT))
        })
    });
    let labels = panel.read_with(&rig.cx, |p, _| p.labels());
    let at = |l: &str| labels.iter().position(|x| x.trim() == l).unwrap_or_else(|| panic!("{l} in {labels:?}"));
    let web = format!("{PROJECT}-web-1");
    assert!(at(PROJECT) < at("web") && at("web") < at(&web), "{labels:?}");
    assert!(labels[at(&web)].starts_with("      "), "the container sits under its service: {labels:?}");
    let ids = panel.read_with(&rig.cx, |p, _| p.ids(&ide_gpui::services::Node::Service(PROJECT.into(), "web".into())));
    assert_eq!(ids.len(), 1, "the service lists its container");

    // The log streams.
    click(&mut rig, format!("svc-container-{SOLO}"));
    let p = panel.clone();
    rig.until("log lines", |cx| {
        p.read_with(cx, |p, _| {
            p.log.as_ref().is_some_and(|(_, lines)| lines.iter().filter(|l| l.text.contains("tick")).count() >= 3)
        })
    });
    assert!(rig.cx.debug_bounds("svc-logs").is_some());

    // Stop, then Start: the list follows.
    click(&mut rig, "svc-stop".into());
    let p = panel.clone();
    rig.until("the stop", |cx| state(&p, cx, SOLO).is_some_and(|s| s != "running"));
    click(&mut rig, "svc-start".into());
    let p = panel.clone();
    rig.until("the start", |cx| state(&p, cx, SOLO).as_deref() == Some("running"));
}

/// Run the test binary with OPENIDEA_DOCKER pointing at tests/common/fake_usage.py
/// and OPENIDEA_TEST_USAGE_DIR pointing at an empty private temporary directory.
#[cfg(unix)]
#[gpui_kit::test]
#[ignore = "requires an isolated fake Docker CLI"]
fn usage_follows_only_visible_selection(cx: &mut TestAppContext) {
    use ide_gpui::services::Node;
    use std::time::Duration;
    let root = std::path::PathBuf::from(std::env::var_os("OPENIDEA_TEST_USAGE_DIR").unwrap());
    let fake = std::path::PathBuf::from(std::env::var_os("OPENIDEA_DOCKER").unwrap());
    assert_eq!(fake.file_name().unwrap(), "fake_usage.py");
    std::fs::write(root.join("cpu"), "4").unwrap();
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Services, window, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.services_panel());
    rig.until("the listed containers", |cx| panel.read_with(cx, |p, _| p.containers().len() == 2));
    let wait = |rig: &mut common::Rig, count: usize, cpu: f64| {
        rig.until("a Docker sample", |cx| {
            panel.read_with(cx, |p, _| {
                p.usage_samples().len() == count && p.usage_samples().back().unwrap()[0] == Some(cpu)
            })
        });
    };
    panel.update(&mut rig.cx, |p, cx| p.select(Node::Container("a".repeat(64)), cx));
    wait(&mut rig, 1, 4.);
    std::fs::write(root.join("cpu"), "70").unwrap();
    rig.cx.executor().advance_clock(Duration::from_secs(3));
    wait(&mut rig, 2, 70.);
    panel.update(&mut rig.cx, |p, cx| p.select(Node::Container("b".repeat(64)), cx));
    wait(&mut rig, 1, 30.);
    panel.update(&mut rig.cx, |p, cx| p.select(Node::Project("demo".into()), cx));
    wait(&mut rig, 1, 100.);
    std::fs::write(root.join("one"), "").unwrap();
    panel.update(&mut rig.cx, |p, cx| p.refresh(cx));
    wait(&mut rig, 1, 70.);
    std::fs::write(root.join("down"), "").unwrap();
    panel.update(&mut rig.cx, |p, cx| p.refresh(cx));
    rig.until("a stopped daemon", |cx| panel.read_with(cx, |p, _| p.error.is_some() && p.usage_samples().is_empty()));
    std::fs::remove_file(root.join("down")).unwrap();
    panel.update(&mut rig.cx, |p, cx| p.refresh(cx));
    wait(&mut rig, 1, 70.);
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.toggle_tool(ToolId::Services, cx)));
    rig.cx.run_until_parked();
    let calls = || std::fs::read(root.join("calls")).unwrap();
    let before = calls();
    rig.cx.executor().advance_clock(Duration::from_secs(10));
    rig.cx.run_until_parked();
    assert!(panel.read_with(&rig.cx, |p, _| p.usage_samples().is_empty()));
    assert_eq!(before, calls());
}

/// Change Limits… of a dev container: Docker applies them at once, they are kept for the next start, and a removed
/// one is said to wait for the next build.
#[gpui_kit::test]
fn the_limits_of_a_dev_container_change_and_come_back_with_it(cx: &mut TestAppContext) {
    use ide_gpui::services::limits::LimitsDialog;
    const DEV: &str = "openidea-services-test-dev";
    if !linux_containers() {
        return;
    }
    struct Remove;
    impl Drop for Remove {
        fn drop(&mut self) {
            docker(&["rm", "-f", DEV]);
        }
    }
    let mut rig = rig_with(cx, &[(".devcontainer/devcontainer.json", b"{ \"image\": \"busybox\" }\n")]);
    let _remove = Remove;
    docker(&["rm", "-f", DEV]);
    let folder = format!("devcontainer.local_folder={}", rig.project().display());
    let run = ["run", "-d", "--name", DEV, "--label", &folder, "busybox", "sleep", "600"];
    assert!(docker(&run), "docker run");
    let applied = || {
        let format = "{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}";
        let out = Command::new("docker").args(["inspect", "--format", format, DEV]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Services, window, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.services_panel());
    rig.until("the container", |cx| state(&panel, cx, DEV).as_deref() == Some("running"));
    click(&mut rig, format!("svc-container-{DEV}"));

    let open = |rig: &mut common::Rig| -> Entity<LimitsDialog> {
        click(rig, "svc-limits".into());
        let view = ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<LimitsDialog>()).expect("the dialog");
        rig.until("the limits", |cx| view.read_with(cx, |v, _| v.status.is_some()));
        view
    };
    let view = open(&mut rig);
    rig.cx.simulate_input("0.5");
    click(&mut rig, "limits-memory".into());
    rig.cx.simulate_input("0.001");
    click(&mut rig, "limits-apply".into());
    rig.until("the refusal", |cx| view.read_with(cx, |v, _| v.error.is_some()));
    assert_eq!(applied(), "0 0", "nothing changed");
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.memory.update(cx, |i, cx| i.set_value("0.25", window, cx)));
    });
    click(&mut rig, "limits-apply".into());
    let closed = |rig: &mut common::Rig| {
        rig.until("the dialog to close", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<LimitsDialog>().is_none()));
    };
    closed(&mut rig);
    assert_eq!(applied(), "500000000 268435456");

    // Another tool lifted the limit; a start from here applies the kept ones again.
    assert!(docker(&["update", "--cpus", "1", DEV]));
    click(&mut rig, "svc-restart".into());
    rig.until("the restart", |_| applied() == "500000000 268435456");
    rig.until("the panel", |cx| panel.read_with(cx, |p, _| !p.busy));

    let view = open(&mut rig);
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cpus.read(cx).value().to_string()), "0.5");
    click(&mut rig, "limits-remove".into());
    rig.until("the removal", |cx| {
        view.read_with(cx, |v, _| {
            v.status.as_ref().is_some_and(|s| s.local_override.is_none() && s.pending_limit_removal.is_some())
        })
    });
    click(&mut rig, "limits-cancel".into());
    closed(&mut rig);
}
