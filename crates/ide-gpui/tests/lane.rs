//! The overview lane: 12 px wide, a press on a mark goes there, typos have a wave and no mark.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, point, px};
use ide_core::{Diagnostic, IdeEvent, Pos, Range, Severity};
use ide_gpui::backend::BackendEvent;
use ide_gpui::editor::DocView;

fn diagnostic(start: Pos, end: Pos, severity: Severity, source: &str) -> Diagnostic {
    Diagnostic {
        range: Range::new(start, end),
        severity,
        message: "bad".into(),
        source: Some(source.into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

#[gpui_kit::test]
fn a_press_on_a_mark_of_the_lane_goes_there_and_typos_have_no_mark(cx: &mut TestAppContext) {
    let text: String = (0..300).map(|i| format!("line {i}\n")).collect();
    let mut rig = rig_with(cx, &[("a.txt", text.as_bytes())]);
    let view = open(&mut rig, "a.txt");
    let file = rig.project().join("a.txt");
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let items = vec![
        diagnostic(Pos::new(150, 0), Pos::new(150, 4), Severity::Error, "test"),
        diagnostic(Pos::new(60, 0), Pos::new(60, 4), Severity::Info, "spelling"),
    ];
    let event = IdeEvent::Diagnostics { path: file.into(), source: "test".into(), items };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();

    view.read_with(&rig.cx, |v, cx| {
        assert_eq!(v.decor.stripe_ranges(cx).len(), 1, "the typo has no mark");
        assert_eq!(v.decor.typo_ranges(cx).len(), 1);
        assert_eq!(v.state.read(cx).overview_lane_width(), Some(px(12.)));
    });
    let (bounds, seen) = view.read_with(&rig.cx, |v, cx| (v.state.read(cx).input_bounds(), v.decor.lane.geometry()));
    let seen = seen.expect("the scrollbar was drawn");
    let y = f32::from(bounds.size.height) * f32::from(ide_gpui::theme::metrics::LH_CODE) * 150. / seen.content;
    let at = point(bounds.right() - px(6.), bounds.top() + px(y));
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx)), Position::new(150, 0));
}

#[gpui_kit::test]
fn the_occurrences_of_the_selected_text_are_marked_on_the_lane(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"alpha one\nbeta\nalpha two\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let executor = rig.cx.executor();
    let marks = |cx: &gpui_kit::VisualTestContext| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        view.read_with(cx, |v, cx| v.decor.selected_ranges(cx))
    };
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(0..5, cx)));
    rig.until("the marks", |cx| marks(cx) == [0..5, 15..20]);
    assert!(view.read_with(&rig.cx, |v, cx| ide_gpui::decor::lane_marks(v, cx).contains(&(15..20))));
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(3..3, cx)));
    rig.until("no marks without a selection", |cx| marks(cx).is_empty());
}
