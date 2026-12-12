//! What the kit Diff paints in each column: an added file shows its text on the right, a deleted one on the left.

use gpui_kit::component::diff::{Diff, DiffFile, DiffInlineUnit, DiffMode, DiffSide, DiffState};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, WindowOptions, div, point, px,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

struct Host {
    state: Entity<DiffState>,
    heard: Rc<RefCell<Vec<(DiffSide, String)>>>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let heard = self.heard.clone();
        let diff = Diff::new(&self.state).on_text_hover(move |hit, _, _, _| {
            if let Some(hit) = hit {
                heard.borrow_mut().push((hit.position().side(), hit.text().to_string()));
            }
        });
        // The nesting of the diff tab: the Diff is given no size of its own.
        div().size_full().flex().flex_row().child(
            div().flex_1().min_w_0().h_full().flex().flex_row().child(div().flex_1().min_w_0().h_full().child(diff)),
        )
    }
}

const GO: [&str; 3] = ["package money", "func Add(a, b int) int {", "\treturn a + b"];

fn patch(old: bool, new: bool) -> String {
    let side = |sign: char, on: bool| -> String {
        if on { GO.iter().map(|l| format!("{sign}{l}\n")).collect() } else { String::new() }
    };
    let (from, to) = (if old { "a/money.go" } else { "/dev/null" }, if new { "b/money.go" } else { "/dev/null" });
    let n = |on: bool| if on { "1,3" } else { "0,0" };
    format!(
        "diff --git a/money.go b/money.go\n--- {from}\n+++ {to}\n@@ -{} +{} @@\n{}{}",
        n(old),
        n(new),
        side('-', old),
        side('+', new)
    )
}

/// Every side and line text the pointer finds when it sweeps the window.
fn sweep(cx: &mut TestAppContext, patch: &str, mode: DiffMode) -> Vec<(DiffSide, String)> {
    sweep_via(cx, patch, mode, mode)
}

/// Starts in `first`, sweeps, switches to `mode` and sweeps again; what the second sweep heard is returned.
fn sweep_via(cx: &mut TestAppContext, patch: &str, first: DiffMode, mode: DiffMode) -> Vec<(DiffSide, String)> {
    let files = DiffFile::parse(patch).unwrap();
    let heard = Rc::new(RefCell::new(Vec::new()));
    let (handle, state) = cx.update(|cx| {
        gpui_kit::init(cx);
        let state = cx.new(|cx| {
            DiffState::new(Vec::new(), cx)
                .with_mode(first)
                .with_context_lines(Some(3))
                .with_inline_unit(Some(DiffInlineUnit::Word))
        });
        let heard = heard.clone();
        let kept = state.clone();
        let (handle, _) =
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| cx.new(|_| Host { state, heard }))
                .unwrap();
        (handle, kept)
    });
    let mut cx = VisualTestContext::from_window(handle, cx);
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
    }
    // The tab renders once with no files while it loads.
    state.update(&mut cx, |s, cx| s.set_files(files, cx));
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
    }
    let sweep = |cx: &mut VisualTestContext| {
        let size = cx.update(|window, _| window.bounds().size);
        let mut y = px(4.);
        while y < size.height.min(px(200.)) {
            let mut x = px(2.);
            while x < size.width {
                cx.simulate_mouse_move(point(x, y), None, Modifiers::none());
                x += px(6.);
            }
            y += px(6.);
        }
    };
    sweep(&mut cx);
    if first != mode {
        heard.borrow_mut().clear();
        state.update(&mut cx, |s, cx| s.set_mode(mode, cx));
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
        }
        sweep(&mut cx);
    }
    let mut seen = heard.borrow().clone();
    seen.dedup();
    seen.sort_by_key(|(side, text)| (*side == DiffSide::Modified, text.clone()));
    seen.dedup();
    seen
}

fn texts(seen: &[(DiffSide, String)], side: DiffSide) -> Vec<&str> {
    seen.iter().filter(|(s, _)| *s == side).map(|(_, t)| t.as_str()).collect()
}

fn sorted() -> Vec<&'static str> {
    let mut v = GO.to_vec();
    v.sort();
    v
}

#[gpui_kit::test]
fn an_added_file_has_its_text_on_the_right_in_unified_and_side_by_side(cx: &mut TestAppContext) {
    for mode in [DiffMode::Unified, DiffMode::Split] {
        let seen = sweep(cx, &patch(false, true), mode);
        assert_eq!(texts(&seen, DiffSide::Modified), sorted(), "{mode:?}: {seen:?}");
    }
}

#[gpui_kit::test]
fn a_deleted_file_has_its_text_on_the_left_in_unified_and_side_by_side(cx: &mut TestAppContext) {
    for mode in [DiffMode::Unified, DiffMode::Split] {
        let seen = sweep(cx, &patch(true, false), mode);
        assert_eq!(texts(&seen, DiffSide::Original), sorted(), "{mode:?}: {seen:?}");
    }
}

#[gpui_kit::test]
fn switching_the_mode_keeps_the_text_of_an_added_file(cx: &mut TestAppContext) {
    for (from, to) in [(DiffMode::Unified, DiffMode::Split), (DiffMode::Split, DiffMode::Unified)] {
        let seen = sweep_via(cx, &patch(false, true), from, to);
        assert_eq!(texts(&seen, DiffSide::Modified), sorted(), "{from:?} then {to:?}: {seen:?}");
    }
}

/// What the first frame after `set_files` painted on the Modified side, with `before` frames drawn while loading.
fn first_frame(cx: &mut TestAppContext, before: usize) -> Vec<String> {
    let heard = Rc::new(RefCell::new(Vec::new()));
    let (handle, state) = cx.update(|cx| {
        gpui_kit::init(cx);
        let state = cx.new(|cx| DiffState::new(Vec::new(), cx).with_mode(DiffMode::Split));
        let kept = state.clone();
        let (handle, _) =
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| cx.new(|_| Host { state, heard }))
                .unwrap();
        (handle, kept)
    });
    let mut cx = VisualTestContext::from_window(handle, cx);
    for _ in 0..before {
        cx.update(|window, cx| _ = window.draw(cx));
    }
    state.update(&mut cx, |s, cx| s.set_files(DiffFile::parse(&patch(false, true)).unwrap(), cx));
    cx.update(|window, cx| _ = window.draw(cx));
    state.read_with(&cx, |s, _| s.painted_lines(DiffSide::Modified))
}

#[gpui_kit::test]
fn the_first_frame_after_the_load_already_paints_the_text_side_by_side(cx: &mut TestAppContext) {
    for before in [0, 1, 3] {
        assert_eq!(first_frame(cx, before), sorted_in_order(), "after {before} frames while loading");
    }
}

fn sorted_in_order() -> Vec<&'static str> {
    GO.iter().copied().collect()
}

/// Shows the Diff only once the state has files, as the diff tab does while it loads.
struct LoadingHost {
    state: Entity<DiffState>,
    renders: Rc<Cell<usize>>,
}

impl Render for LoadingHost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let loaded = !self.state.read(cx).files().is_empty();
        div().size_full().children(loaded.then(|| Diff::new(&self.state)))
    }
}

#[gpui_kit::test]
fn a_paint_that_records_a_new_viewport_is_followed_by_a_frame(cx: &mut TestAppContext) {
    let files = DiffFile::parse(&patch(false, true)).unwrap();
    let renders = Rc::new(Cell::new(0));
    let (handle, state) = cx.update(|cx| {
        gpui_kit::init(cx);
        let state = cx.new(|cx| DiffState::new(Vec::new(), cx).with_mode(DiffMode::Split).with_context_lines(Some(3)));
        let kept = state.clone();
        let renders = renders.clone();
        let (handle, _) = gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
            cx.new(|_| LoadingHost { state, renders })
        })
        .unwrap();
        (handle, kept)
    });
    let mut cx = VisualTestContext::from_window(handle, cx);
    cx.run_until_parked();
    state.update(&mut cx, |s, cx| s.set_files(files, cx));
    cx.run_until_parked();
    let size = cx.update(|window, _| window.bounds().size);
    let before = renders.get();
    // The window draws only when it is dirty, as on the platform: nothing forces a frame after the resize.
    cx.simulate_resize(gpui_kit::size(size.width / 2., size.height));
    cx.run_until_parked();
    let drawn = renders.get() - before;
    assert!(
        drawn >= 2,
        "the resize drew {drawn} frame(s); the paint recorded the new viewport but no frame laid out again"
    );
    let painted = state.read_with(&cx, |s, _| s.painted_lines(DiffSide::Modified));
    assert_eq!(painted, GO);
}
