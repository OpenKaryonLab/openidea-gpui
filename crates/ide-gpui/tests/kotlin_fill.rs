//! Fill Missing Arguments: a fill from the host is one snippet edit whose tab stops walk the values, undone in one step;
//! several fills are listed to pick from.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::TestAppContext;
use ide_core::{Pos, Range};
use ide_lsp::types::KotlinFill;

const CALL: &str = "call(1)\n";

fn fill(label: &str, snippet: &str) -> KotlinFill {
    KotlinFill {
        label: label.into(),
        range: Range { start: Pos::new(0, 6), end: Pos::new(0, 6) },
        snippet: snippet.into(),
    }
}

fn open(
    rig: &mut Rig,
) -> (gpui_kit::Entity<ide_gpui::editor::DocView>, gpui_kit::Entity<gpui_kit::component::input::EditorState>) {
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    (view, state)
}

fn text(
    rig: &Rig,
    state: &gpui_kit::Entity<gpui_kit::component::input::EditorState>,
) -> (String, std::ops::Range<usize>) {
    state.read_with(&rig.cx, |s, _| (s.text().to_string(), s.selected_range()))
}

#[gpui_kit::test]
fn one_fill_applies_at_once_and_tab_walks_its_stops(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", CALL.as_bytes())]);
    let (view, state) = open(&mut rig);
    let one = fill("call(a: Int, b: Int, c: Int)", ", b = ${1:TODO()}, c = ${2:TODO()}");
    view.update_in(&mut rig.cx, |v, window, cx| v.apply_fills(vec![one], window, cx));
    rig.cx.run_until_parked();
    let (after, selected) = text(&rig, &state);
    assert_eq!(after, "call(1, b = TODO(), c = TODO())\n");
    assert_eq!(&after[selected.clone()], "TODO()");
    rig.cx.simulate_keystrokes("tab");
    let (after, second) = text(&rig, &state);
    assert_eq!(&after[second.clone()], "TODO()");
    assert!(second.start > selected.start);

    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, CALL, "one undo restores the call");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn several_fills_are_listed_and_the_picked_one_applies(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", CALL.as_bytes())]);
    let (view, state) = open(&mut rig);
    let fills =
        vec![fill("call(a: Int, b: Int)", ", b = ${1:TODO()}"), fill("call(a: Int, c: Int)", ", c = ${1:TODO()}")];
    view.update_in(&mut rig.cx, |v, window, cx| v.apply_fills(fills, window, cx));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, CALL, "nothing applies before the pick");
    rig.cx.simulate_keystrokes("down down enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "call(1, c = TODO())\n");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}
