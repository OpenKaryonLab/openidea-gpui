//! The context menus of Services against a scripted `docker`: Create Terminal, as root, and Push Image, whose output
//! is the image's log. Its own test binary: `OPENIDEA_DOCKER` names the script for the whole process.
#![cfg(unix)]

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, point, px};
use ide_gpui::workspace::ToolId;
use std::os::unix::fs::PermissionsExt as _;

const DOCKER: &str = r#"#!/bin/sh
echo "$@" >> "$OPENIDEA_TEST_DOCKER_LOG"
case "$1" in
  version) echo '{"Server":{"Version":"27.0.0"}}' ;;
  ps) echo '{"ID":"abc123","Names":"web","State":"running","Status":"Up","Labels":""}' ;;
  image) echo '{"ID":"sha256:feed","Repository":"app","Tag":"latest","Size":"5MB","CreatedSince":"now"}' ;;
  logs) i=0; while [ $i -lt 200 ]; do echo "line $i"; i=$((i+1)); done ;;
  push) echo "The push refers to $2" ;;
  exec) echo "shell ready"; exec cat ;;
esac
"#;

fn at(rig: &mut Rig, selector: &'static str) -> gpui_kit::Point<gpui_kit::Pixels> {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not on screen")).center()
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = at(rig, selector);
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

fn menu(rig: &mut Rig, row: &'static str, item: &'static str) {
    let at = at(rig, row);
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    rig.cx.run_until_parked();
    click(rig, item);
}

#[gpui_kit::test]
fn containers_open_terminals_and_images_are_pushed(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let (docker, calls) = (tmp.path().join("docker"), tmp.path().join("calls"));
    std::fs::write(&docker, DOCKER).unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: the only test of this binary; nothing else reads the environment yet.
    unsafe {
        std::env::set_var("OPENIDEA_DOCKER", &docker);
        std::env::set_var("OPENIDEA_TEST_DOCKER_LOG", &calls);
    }
    let called = |line: &str| std::fs::read_to_string(&calls).unwrap_or_default().lines().any(|l| l == line);
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Services, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.services_panel());
    let p = panel.clone();
    rig.until("the container", |cx| p.read_with(cx, |p, _| p.container_named("web").is_some()));

    // The log follows its end until it is scrolled up; the button takes it back there.
    click(&mut rig, "svc-container-web");
    let p = panel.clone();
    rig.until("the log", |cx| p.read_with(cx, |p, _| p.log.as_ref().is_some_and(|(_, l)| l.len() == 200)));
    let position = at(&mut rig, "svc-logs");
    let scroll = |rig: &mut Rig, y: f32| {
        let delta = ScrollDelta::Pixels(point(px(0.), px(y)));
        rig.cx.simulate_event(ScrollEvent { position, delta, ..Default::default() });
        rig.cx.run_until_parked();
    };
    scroll(&mut rig, 200.);
    assert!(!panel.read_with(&rig.cx, |p, _| p.follow_end), "scrolling up stops following");
    click(&mut rig, "svc-scroll-end");
    assert!(panel.read_with(&rig.cx, |p, _| p.follow_end));

    // Push Image asks for the name, starting from the image's own.
    click(&mut rig, "svc-images");
    let folded = panel.read_with(&rig.cx, |p, _| p.labels());
    assert!(!folded.iter().any(|l| l.contains("app:latest")), "images start folded: {folded:?}");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(ide_gpui::services::Node::Images, cx)));
    menu(&mut rig, "svc-image-app:latest", "svc-menu-2");
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert!(overlay.read_with(&rig.cx, |o, _| o.is_open()));
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    rig.cx.simulate_input("registry.example.com/team/app:1.0");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Push", window, cx)));
    let (p, w) = (panel.clone(), ws.clone());
    rig.until("the push", |cx| {
        let said = |t: &str| t == "Pushed registry.example.com/team/app:1.0";
        w.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| said(&e.text)))
            && p.read_with(cx, |p, _| {
                p.log.as_ref().is_some_and(|(_, l)| l.iter().any(|l| l.text.contains("The push refers to registry")))
            })
    });
    assert!(called("tag app:latest registry.example.com/team/app:1.0"));

    // Create Terminal, then as root: a tab each, named after the container.
    let shell = "sh -c command -v bash >/dev/null 2>&1 && exec bash || exec sh";
    let term = ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    for (item, title, line) in [
        ("svc-menu-0", "web", format!("exec -it abc123 {shell}")),
        ("svc-menu-1", "web (root)", format!("exec -it -u 0 abc123 {shell}")),
    ] {
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Services, window, cx)));
        menu(&mut rig, "svc-container-web", item);
        let t = term.clone();
        rig.until_clocked("the terminal", |cx| {
            cx.update(|window, _| window.refresh());
            called(&line) && t.read_with(cx, |t, _| (0..t.tab_count()).any(|i| t.tab_title(i) == Some(title)))
        });
    }
}
