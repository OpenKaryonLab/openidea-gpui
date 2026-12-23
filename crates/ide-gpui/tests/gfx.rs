mod common;

use common::{Rig, rig, rig_with};
use gpui_kit::{AppContext as _, IntoElement, Render, WindowOptions, WindowVisibility, div};
use ide_gpui::theme::{self, Setting};
use std::time::Duration;

struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut gpui_kit::Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        div()
    }
}

fn activate(rig: &mut Rig) {
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, _| window.is_window_active()));
    wait(rig, Duration::from_secs(5));
    rig.ws.update(&mut rig.cx, |w, _| w.gfx().trims = 0);
}

fn trims(rig: &mut Rig) -> usize {
    rig.ws.update(&mut rig.cx, |w, _| w.gfx().trims)
}

fn frames(rig: &mut Rig) -> usize {
    rig.ws.update(&mut rig.cx, |w, _| w.gfx().frames)
}

fn wait(rig: &mut Rig, time: Duration) {
    rig.cx.executor().advance_clock(time);
    rig.cx.run_until_parked();
}

fn draw(rig: &mut Rig) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

/// Activating another window takes the focus away from the rig's window.
fn deactivate(rig: &mut Rig) {
    let (other, _) =
        rig.cx.update(|_, cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Blank)).unwrap());
    other.update(&mut rig.cx, |_, window, _| window.activate_window()).unwrap();
    rig.cx.run_until_parked();
    assert!(!rig.cx.update(|window, _| window.is_window_active()));
}

#[gpui_kit::test]
fn an_inactive_quiet_window_is_trimmed_once(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = rig(cx);
    // A frame of something that finishes in the background starts the wait over: not what this is about.
    loop {
        activate(&mut rig);
        deactivate(&mut rig);
        let drawn = frames(&mut rig);
        wait(&mut rig, Duration::from_millis(1900));
        let early = trims(&mut rig);
        wait(&mut rig, Duration::from_millis(200));
        let trimmed = trims(&mut rig);
        wait(&mut rig, Duration::from_secs(20));
        if frames(&mut rig) == drawn {
            assert_eq!((early, trimmed, trims(&mut rig)), (0, 1, 1));
            break;
        }
    }
}

#[gpui_kit::test]
fn an_active_window_is_never_trimmed(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = rig(cx);
    activate(&mut rig);
    draw(&mut rig);
    wait(&mut rig, Duration::from_secs(20));
    draw(&mut rig);
    wait(&mut rig, Duration::from_secs(20));
    assert_eq!(trims(&mut rig), 0);
}

#[gpui_kit::test]
fn a_hidden_window_is_trimmed(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = rig(cx);
    activate(&mut rig);
    let handle = rig.cx.update(|window, _| window.window_handle());
    cx.simulate_window_visibility_change(handle, WindowVisibility::Hidden);
    wait(&mut rig, Duration::from_millis(2100));
    assert_eq!(trims(&mut rig), 1);
}

#[gpui_kit::test]
fn frames_keep_the_window_from_being_trimmed(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = rig(cx);
    activate(&mut rig);
    deactivate(&mut rig);
    for _ in 0..5 {
        wait(&mut rig, Duration::from_secs(1));
        draw(&mut rig);
    }
    assert_eq!(trims(&mut rig), 0);
    wait(&mut rig, Duration::from_millis(2100));
    assert_eq!(trims(&mut rig), 1);
}

#[gpui_kit::test]
fn a_window_that_is_active_again_in_time_is_not_trimmed(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = rig(cx);
    activate(&mut rig);
    deactivate(&mut rig);
    wait(&mut rig, Duration::from_secs(1));
    rig.cx.update(|window, _| window.activate_window());
    rig.cx.run_until_parked();
    assert!(rig.cx.update(|window, _| window.is_window_active()));
    wait(&mut rig, Duration::from_secs(10));
    assert_eq!(trims(&mut rig), 0);
}

#[gpui_kit::test]
fn trim_off_trims_nothing(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = rig(cx);
    activate(&mut rig);
    rig.ws.update(&mut rig.cx, |w, _| w.gfx().enabled = false);
    deactivate(&mut rig);
    wait(&mut rig, Duration::from_secs(10));
    assert_eq!(trims(&mut rig), 0);
}

#[gpui_kit::test]
fn the_caret_stops_repainting_after_ten_quiet_seconds(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"hello\n")]);
    activate(&mut rig);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.cx.simulate_input("x");
    for _ in 0..22 {
        wait(&mut rig, Duration::from_millis(500));
    }
    let before = frames(&mut rig);
    for _ in 0..10 {
        wait(&mut rig, Duration::from_millis(500));
    }
    assert_eq!(frames(&mut rig), before, "the caret still repaints");
    rig.cx.simulate_input("y");
    for _ in 0..3 {
        wait(&mut rig, Duration::from_millis(500));
    }
    assert!(frames(&mut rig) > before, "a key does not start the blinking again");

    rig.cx.update(|_, cx| theme::set_setting(Setting { theme: "dark".into(), ..Setting::default() }, false, cx));
    let policy = rig.cx.update(|_, cx| cx.global::<gpui_kit::component::Theme>().cursor_blink);
    assert_eq!(policy, ide_gpui::gfx::caret_policy(ide_gpui::gfx::config()));
}
