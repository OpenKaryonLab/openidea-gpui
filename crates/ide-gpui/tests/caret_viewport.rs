use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::component::input::{Editor, EditorState, Input, InputState};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext, VisualTestContext,
    Window, div, point, px, size,
};
use std::{cell::Cell, rc::Rc, time::Duration};

struct Harness(Entity<EditorState>);

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(Editor::new(&self.0))
    }
}

#[gpui_kit::test]
fn offscreen_carets_do_not_repaint_while_visible_primary_and_secondary_carets_blink(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut editor = None;
    let window = cx.open_window(size(px(240.), px(140.)), |window, cx| {
        let state = cx.new(|cx| EditorState::new(window, cx).default_value("row\n".repeat(300)));
        editor = Some(state.clone());
        Harness(state)
    });
    let editor = editor.unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let height = cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.focus(window, cx));
        window.draw(cx).clear(cx);
        editor.read(cx).cursor_layout().unwrap().1
    });
    cx.run_until_parked();
    let changes = Rc::new(Cell::new(0));
    let seen = changes.clone();
    let _observe = cx.update(|_, cx| cx.observe(&editor, move |_, _| seen.set(seen.get() + 1)));
    let tick = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
    };

    let before = changes.get();
    let wakes = cx.frame_wake_count();
    tick(&mut cx);
    assert!(changes.get() > before, "the visible caret must blink");
    assert!(cx.frame_wake_count() > wakes, "a visible caret must invalidate its rendered window");
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.set_scroll_offset(point(px(0.), -(height * 50.)), cx));
        window.draw(cx).clear(cx);
        assert!(editor.read(cx).scroll_y_f64() < -100.);
        assert_eq!(editor.read(cx).cursor(), 0);
    });
    cx.run_until_parked();
    let before = changes.get();
    let wakes = cx.frame_wake_count();
    tick(&mut cx);
    assert_eq!(changes.get(), before, "an offscreen caret must not invalidate the editor");
    assert_eq!(cx.frame_wake_count(), wakes, "an offscreen blink must not wake the rendered window");

    cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.set_selections(&[(0..0, false), (208..208, false)], cx));
        window.draw(cx).clear(cx);
        editor.update(cx, |state, cx| state.set_scroll_offset(point(px(0.), -(height * 50.)), cx));
        window.draw(cx).clear(cx);
        assert!(editor.read(cx).scroll_y_f64() < -100.);
        assert_eq!(editor.read(cx).cursor(), 0);
        assert_eq!(editor.read(cx).selections().len(), 2);
    });
    cx.run_until_parked();
    let before = changes.get();
    let wakes = cx.frame_wake_count();
    tick(&mut cx);
    assert!(changes.get() > before, "a visible secondary caret must still blink");
    assert!(cx.frame_wake_count() > wakes, "a visible secondary caret must invalidate its rendered window");

    cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.set_scroll_offset(point(px(0.), px(0.)), cx));
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    let before = changes.get();
    let wakes = cx.frame_wake_count();
    tick(&mut cx);
    assert!(changes.get() > before, "scrolling back must restore caret updates");
    assert!(cx.frame_wake_count() > wakes, "scrolling back must restore rendered caret updates");
}

struct PasswordHarness(Entity<InputState>);

impl Render for PasswordHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(Input::new(&self.0))
    }
}

#[gpui_kit::test]
fn masked_non_ascii_carets_keep_blinking(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut input = None;
    let window = cx.open_window(size(px(240.), px(140.)), |window, cx| {
        let state = cx.new(|cx| InputState::new(window, cx).default_value("\u{1f9ec}".repeat(4)).masked(true));
        input = Some(state.clone());
        PasswordHarness(state)
    });
    let input = input.unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_selections(&[(16..16, false)], cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    let changes = Rc::new(Cell::new(0));
    let seen = changes.clone();
    let _observe = cx.update(|_, cx| cx.observe(&input, move |_, _| seen.set(seen.get() + 1)));
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert!(changes.get() > 0, "document and masked display byte offsets differ, but the caret is visible");
}

#[gpui_kit::test]
fn scrolling_past_the_caret_only_requests_ime_coordinates_when_its_row_returns(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut editor = None;
    let window = cx.open_window(size(px(240.), px(140.)), |window, cx| {
        let state = cx.new(|cx| EditorState::new(window, cx).default_value("αβγ\n".repeat(300)));
        editor = Some(state.clone());
        Harness(state)
    });
    let editor = editor.unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, cx| {
        // Isolate caret callbacks from scrollbar animations.
        cx.set_reduce_motion(true);
        editor.update(cx, |state, cx| state.focus(window, cx));
        let frame = |window: &mut Window, cx: &mut gpui_kit::App| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx)
        };
        assert_eq!(frame(window, cx), 1, "initial caret");
        assert_eq!(frame(window, cx), 0);
        let height = editor.read(cx).cursor_layout().unwrap().1;
        for row in [50., 53., 56., 53.] {
            editor.update(cx, |state, cx| state.set_scroll_offset(point(px(0.), -(height * row)), cx));
            let requests = frame(window, cx);
            assert!(editor.read(cx).scroll_y_f64() < -100.);
            assert_eq!(editor.read(cx).cursor(), 0);
            assert_eq!(requests, 0, "offscreen at row {row}");
        }
        editor.update(cx, |state, cx| state.set_scroll_offset(point(px(0.), px(0.)), cx));
        assert_eq!(frame(window, cx), 1, "same caret visible again");
        assert_eq!(frame(window, cx), 0);
        editor.update(cx, |state, cx| state.set_selected_range(2..2, cx));
        assert_eq!(frame(window, cx), 1, "caret moved in UTF-8 text");
    });
}

fn wakes_after_scroll(cx: &mut TestAppContext, mode: ScrollbarMode) -> usize {
    let mut editor = None;
    let window = cx.open_window(size(px(240.), px(140.)), |window, cx| {
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx).default_value("row\n".repeat(300));
            state.set_scrollbar_renderer(Some(Rc::new(move |context, _, _| {
                Scrollbar::vertical(&context).mode(mode).into_any_element()
            })));
            state
        });
        editor = Some(state.clone());
        Harness(state)
    });
    let editor = editor.unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        editor.update(cx, |state, cx| state.set_scroll_offset(point(px(0.), px(-500.)), cx));
        window.draw(cx).clear(cx);
        assert!(editor.read(cx).scroll_y_f64() < -100.);
    });
    cx.run_until_parked();
    let wakes = cx.frame_wake_count();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    cx.frame_wake_count() - wakes
}

#[gpui_kit::test]
fn the_idle_deadline_only_wakes_scrollbars_that_can_fade(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    assert!(wakes_after_scroll(cx, ScrollbarMode::Scrolling) > 0);
    assert!(wakes_after_scroll(cx, ScrollbarMode::Hover) > 0);
    assert_eq!(wakes_after_scroll(cx, ScrollbarMode::Always), 0);
}
