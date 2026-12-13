//! The Data view of a CSV file: only the cells in view are built, and the grid keeps undo, redo and save.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ScrollDelta, ScrollEvent, TestAppContext};
use gpui_kit::{point, px};

fn open_data(rig: &mut Rig, name: &str) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    click(rig, "delimited-Data", 1);
}

fn shown(rig: &mut Rig, selector: &'static str) -> bool {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).is_some()
}

fn click(rig: &mut Rig, selector: &'static str, count: usize) {
    assert!(shown(rig, selector), "{selector} is on screen");
    let at = rig.cx.debug_bounds(selector).unwrap().center();
    for click_count in 1..=count {
        let button = MouseButton::Left;
        let modifiers = Modifiers::none();
        rig.cx.simulate_event(MouseDownEvent { position: at, button, modifiers, click_count, first_mouse: false });
        rig.cx.simulate_event(MouseUpEvent { position: at, button, modifiers, click_count });
    }
    rig.cx.run_until_parked();
}

fn text(rig: &Rig) -> String {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn the_data_view_builds_only_the_cells_in_view(cx: &mut TestAppContext) {
    let header: Vec<String> = (0..200).map(|c| format!("h{c}")).collect();
    let mut csv = header.join(",") + "\n";
    for r in 0..300 {
        csv += &(0..200).map(|c| format!("{r}.{c}")).collect::<Vec<_>>().join(",");
        csv += "\n";
    }
    let mut rig = rig_with(cx, &[("wide.csv", csv.as_bytes())]);
    open_data(&mut rig, "wide.csv");
    assert!(shown(&mut rig, "data-cell-0-0"));
    assert!(!shown(&mut rig, "data-cell-0-199"), "a column far to the right is not built");
    assert!(!shown(&mut rig, "data-cell-99-0"), "a row far below is not built");

    let at = rig.cx.debug_bounds("delimited-data").expect("the grid").center();
    for delta in [point(px(-40_000.), px(0.)), point(px(0.), px(-40_000.))] {
        rig.cx.simulate_event(ScrollEvent { position: at, delta: ScrollDelta::Pixels(delta), ..Default::default() });
    }
    assert!(shown(&mut rig, "data-cell-99-199"), "the last cell of the page after scrolling to it");
    assert!(!shown(&mut rig, "data-cell-0-0"));
}

#[gpui_kit::test]
fn the_grid_has_the_keyboard_for_undo_redo_and_save(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.csv", b"id,code\n1,\"007\"\n")]);
    open_data(&mut rig, "a.csv");
    let in_grid =
        |rig: &mut Rig| rig.cx.update(|window, _| window.context_stack().iter().any(|c| c.contains("DelimitedGrid")));
    assert!(in_grid(&mut rig), "the Data view takes the focus");

    click(&mut rig, "data-cell-1-1", 2);
    let (select_all, undo, redo) =
        if cfg!(target_os = "macos") { ("cmd-a", "cmd-z", "cmd-shift-z") } else { ("ctrl-a", "ctrl-z", "ctrl-y") };
    rig.cx.simulate_keystrokes(select_all);
    rig.cx.simulate_input("008");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Apply", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "id,code\n1,\"008\"\n");
    assert!(in_grid(&mut rig), "the grid has the keyboard again after the edit");

    rig.cx.simulate_keystrokes(undo);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "id,code\n1,\"007\"\n");
    rig.cx.simulate_keystrokes(redo);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "id,code\n1,\"008\"\n");

    rig.cx.simulate_keystrokes("cmd-s");
    let file = rig.project().join("a.csv");
    rig.until("the save", |_| std::fs::read_to_string(&file).is_ok_and(|t| t.contains("008")));
}
