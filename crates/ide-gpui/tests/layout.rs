//! Dragged sizes survive hiding a tool window; the branch popup closes the way popups do.

mod common;

use common::{Rig, rig};
use gpui_kit::{MouseButton, MouseDownEvent, TestAppContext, point, px};
use ide_gpui::workspace::ToolId;

fn size_of(rig: &Rig, bottom: bool, index: usize) -> f32 {
    rig.ws.read_with(&rig.cx, |w, cx| {
        let (side, below) = w.splits();
        f32::from(if bottom { below } else { side }.read(cx).sizes()[index])
    })
}

fn drag(rig: &mut Rig, bottom: bool, index: usize, size: f32) {
    let state = rig.ws.read_with(&rig.cx, |w, _| if bottom { w.splits().1.clone() } else { w.splits().0.clone() });
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.resize_panel(index, px(size), window, cx)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_bottom_and_side_sizes_are_kept_while_hidden(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Terminal, cx)));
    rig.cx.run_until_parked();
    assert!((size_of(&rig, true, 1) - 220.).abs() < 1., "default height {}", size_of(&rig, true, 1));
    drag(&mut rig, true, 1, 400.);
    drag(&mut rig, false, 0, 340.);
    assert!((size_of(&rig, true, 1) - 400.).abs() < 1.);
    assert!((size_of(&rig, false, 0) - 340.).abs() < 1.);

    for tool in [ToolId::Terminal, ToolId::Project] {
        rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(tool, cx)));
        rig.cx.run_until_parked();
        rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(tool, cx)));
        rig.cx.run_until_parked();
    }
    assert!((size_of(&rig, true, 1) - 400.).abs() < 1., "height after hide/show {}", size_of(&rig, true, 1));
    assert!((size_of(&rig, false, 0) - 340.).abs() < 1., "width after hide/show {}", size_of(&rig, false, 0));
}

fn git(rig: &Rig, args: &[&str]) {
    common::git_cli(&rig.project(), args);
}

#[gpui_kit::test]
fn the_branch_popup_closes_on_escape_and_on_a_click_outside(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    std::fs::write(rig.project().join("a.txt"), "a\n").unwrap();
    git(&rig, &["init", "-q"]);
    git(&rig, &["add", "."]);
    git(&rig, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "first"]);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.git_bar().clone());
    let b = bar.clone();
    rig.until("the repository", |cx| b.read_with(cx, |b, cx| b.git().read(cx).branch_name().is_some()));
    rig.cx.run_until_parked();

    rig.cx.update(|_, cx| bar.update(cx, |b, cx| b.toggle(cx)));
    rig.cx.run_until_parked();
    assert!(bar.read_with(&rig.cx, |b, _| b.is_open()));
    rig.cx.simulate_keystrokes("escape");
    assert!(!bar.read_with(&rig.cx, |b, _| b.is_open()), "escape closes it");

    rig.cx.update(|_, cx| bar.update(cx, |b, cx| b.toggle(cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_event(MouseDownEvent {
        position: point(px(900.), px(600.)),
        button: MouseButton::Left,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    });
    assert!(!bar.read_with(&rig.cx, |b, _| b.is_open()), "a click outside closes it");
}
