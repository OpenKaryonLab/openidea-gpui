use gpui_kit::component::input::{Editor, EditorState};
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
        let state = cx.new(|cx| {
            EditorState::new(window, cx).default_value(
                "row
"
                .repeat(300),
            )
        });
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
    tick(&mut cx);
    assert!(changes.get() > before, "the visible caret must blink");
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.set_scroll_offset(point(px(0.), -(height * 50.)), cx));
        window.draw(cx).clear(cx);
        assert!(editor.read(cx).scroll_y_f64() < -100.);
        assert_eq!(editor.read(cx).cursor(), 0);
    });
    cx.run_until_parked();
    let before = changes.get();
    tick(&mut cx);
    assert_eq!(changes.get(), before, "an offscreen caret must not invalidate the editor");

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
    tick(&mut cx);
    assert!(changes.get() > before, "a visible secondary caret must still blink");

    cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.set_scroll_offset(point(px(0.), px(0.)), cx));
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    let before = changes.get();
    tick(&mut cx);
    assert!(changes.get() > before, "scrolling back must restore caret updates");
}
