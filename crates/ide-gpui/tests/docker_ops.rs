//! What the Services window asks a scripted `docker` for: Pull Image (from the window and from a Dockerfile), Exec,
//! Scale and Create Container, and the stream of events, opened again after it ended. Its own test binary:
//! `OPENIDEA_DOCKER` names the script for the whole process.
#![cfg(unix)]

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Modifiers, MouseButton, TestAppContext};
use ide_gpui::services::ServicesPanel;
use ide_gpui::services::create::CreateDialog;
use ide_gpui::services::image::{PullImage, image_at};
use ide_gpui::workspace::ToolId;
use std::os::unix::fs::PermissionsExt as _;

const DOCKER: &str = r#"#!/bin/sh
echo "$@" >> "$OPENIDEA_TEST_DOCKER_LOG"
DIR=$(dirname "$OPENIDEA_TEST_DOCKER_LOG")
case "$1" in
  version) echo '{"Server":{"Version":"27.0.0"}}' ;;
  ps) echo '{"ID":"abc123","Names":"shop-web-1","State":"running","Status":"Up","Labels":"com.docker.compose.project=shop,com.docker.compose.service=web,com.docker.compose.project.config_files='$DIR'/compose.yaml,com.docker.compose.project.working_dir='$DIR'"}'
      if test -f "$DIR/late"; then echo '{"ID":"def456","Names":"late","State":"running","Status":"Up","Labels":""}'; fi ;;
  image) echo '{"ID":"sha256:feed","Repository":"team/app","Tag":"latest","Size":"5MB","CreatedSince":"now"}' ;;
  pull) echo "Pulling $*" ;;
  exec) echo "ran $*"; exec cat ;;
esac
"#;

fn at(rig: &mut Rig, selector: &'static str) -> gpui_kit::Point<gpui_kit::Pixels> {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not on screen")).center()
}

fn menu(rig: &mut Rig, row: &'static str, item: &'static str) {
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Services, window, cx)));
    let row = at(rig, row);
    rig.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
    rig.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
    let item = at(rig, item);
    rig.cx.simulate_click(item, Modifiers::default());
    rig.cx.run_until_parked();
}

/// Types `text` over what the prompt offers and picks `label`; the offered text.
fn answer(rig: &mut Rig, text: &str, label: &'static str) {
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    rig.cx.simulate_input(text);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
    rig.cx.run_until_parked();
}

fn said(rig: &Rig, text: &str) -> bool {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == text))
}

#[gpui_kit::test]
fn images_are_pulled_and_started_commands_run_and_services_scale(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let (docker, calls) = (tmp.path().join("docker"), tmp.path().join("calls"));
    std::fs::write(tmp.path().join("compose.yaml"), "services:\n  web:\n    image: nginx\n").unwrap();
    std::fs::write(&docker, DOCKER).unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: the only test of this binary; nothing else reads the environment yet.
    unsafe {
        std::env::set_var("OPENIDEA_DOCKER", &docker);
        std::env::set_var("OPENIDEA_TEST_DOCKER_LOG", &calls);
    }
    let count = |line: &str| std::fs::read_to_string(&calls).unwrap_or_default().lines().filter(|l| *l == line).count();
    let called = |line: &str| count(line) > 0;
    let mut rig = rig_with(cx, &[("Dockerfile", b"FROM --platform=linux/amd64 nginx:1.27\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Services, window, cx)));
    let panel: gpui_kit::Entity<ServicesPanel> = ws.read_with(&rig.cx, |w, _| w.services_panel());
    let p = panel.clone();
    rig.until("the container", |cx| p.read_with(cx, |p, _| p.container_named("shop-web-1").is_some()));

    // The script's stream of events ends at once: the window opens it again and shows what appeared meanwhile.
    std::fs::write(tmp.path().join("late"), "").unwrap();
    let events = || {
        let calls = std::fs::read_to_string(&calls).unwrap_or_default();
        calls.lines().filter(|l| l.starts_with("events")).count()
    };
    let p = panel.clone();
    rig.until_clocked("the stream opened again", |cx| {
        cx.update(|window, _| window.refresh());
        events() > 1 && p.read_with(cx, |p, _| p.container_named("late").is_some())
    });

    menu(&mut rig, "svc-images", "svc-menu-5");
    answer(&mut rig, "postgres:16", "Pull");
    let p = panel.clone();
    rig.until("the pull", |cx| {
        p.read_with(cx, |p, _| {
            p.log.as_ref().is_some_and(|(_, l)| l.iter().any(|l| l.text.contains("Pulling pull postgres:16")))
        })
    });
    let w = ws.clone();
    rig.until("the notice", |cx| {
        w.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == "Pulled postgres:16"))
    });

    // From the Dockerfile, for the platform it names; a name with a variable left in it is asked for.
    let image = image_at(&rig.project().join("Dockerfile"), "FROM --platform=linux/amd64 nginx:1.27\n", 30).unwrap();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.pull_image(&image, window, cx)));
    let w = ws.clone();
    rig.until("the second pull", |cx| {
        w.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == "Pulled nginx:1.27"))
    });
    assert!(called("pull --platform=linux/amd64 nginx:1.27"));
    let open = PullImage { reference: "python:$V".into(), platform: None, resolved: false };
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.pull_image(&open, window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned)).as_deref(), Some("Pull Image"));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));

    // Scale: only a number, and the containers it keeps are not created again.
    menu(&mut rig, "svc-service-shop/web", "svc-menu-7");
    answer(&mut rig, "0", "Scale");
    assert!(said(&rig, "0 is not a number from 1 to 9999"));
    menu(&mut rig, "svc-service-shop/web", "svc-menu-7");
    answer(&mut rig, "3", "Scale");
    let dir = tmp.path().display();
    let line = format!(
        "compose --project-name shop --file {dir}/compose.yaml --project-directory {dir} up --detach --no-recreate \
         --no-deps --scale web=3 -- web"
    );
    rig.until("the scaling", |_| called(&line));
    let w = ws.clone();
    rig.until("the scaling's end", |cx| {
        w.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == "Scaled web"))
    });

    // Exec runs the words as they are, and offers the command the next time.
    menu(&mut rig, "svc-container-shop-web-1", "svc-menu-4");
    answer(&mut rig, "ls -la '/my dir'", "Run");
    rig.until_clocked("the command", |cx| {
        cx.update(|window, _| window.refresh());
        called("exec -it abc123 ls -la /my dir")
    });
    let term = ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    let titled = |rig: &Rig, title: &str| {
        term.read_with(&rig.cx, |t, _| (0..t.tab_count()).any(|i| t.tab_title(i) == Some(title)))
    };
    assert!(titled(&rig, "shop-web-1: ls"));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(ide_gpui::services::Node::Images, cx)));
    menu(&mut rig, "svc-image-team/app:latest", "svc-menu-6");
    let dialog = ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<CreateDialog>()).expect("the dialog");
    let ports = dialog.read_with(&rig.cx, |d, _| d.input(1).clone());
    rig.cx.update(|window, cx| ports.update(cx, |i, cx| i.set_value("8080:80", window, cx)));
    let run = at(&mut rig, "svc-create-run");
    rig.cx.simulate_click(run, Modifiers::default());
    rig.until_clocked("the container's start", |cx| {
        cx.update(|window, _| window.refresh());
        called("run -d --name app -p 8080:80 team/app:latest")
    });
    assert!(titled(&rig, "app"));
}
