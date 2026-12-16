//! The Hierarchy tool window: type and call hierarchy through the fake language server.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::component::input::Position;
use gpui_kit::{Modifiers, TestAppContext};

const SOURCE: &[u8] = b"class Base\nclass Child < Base\nfn helper()\nfn caller()\n  helper()\n";

fn wait(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    rig.until_clocked(what, |cx| {
        cx.update(|window, _| window.refresh());
        done(cx)
    });
}

#[gpui_kit::test]
fn ctrl_h_and_ctrl_alt_h_fill_the_window_and_a_click_opens_the_hit(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", SOURCE)]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 4));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = |rig: &mut Rig, row: u32| {
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_cursor_position(Position::new(row, 0), window, cx);
        });
        rig.cx.run_until_parked();
    };
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    let rows = |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.rows());

    at(&mut rig, 0);
    rig.cx.simulate_keystrokes("ctrl-h");
    wait(&mut rig, "the subtypes", |cx| panel.read_with(cx, |p, _| p.rows().len() == 2));
    assert_eq!(rows(&rig), ["Base", "Child"]);

    at(&mut rig, 2);
    rig.cx.simulate_keystrokes("ctrl-alt-h");
    wait(&mut rig, "the callers", |cx| panel.read_with(cx, |p, _| p.rows().len() == 2));
    assert_eq!(rows(&rig), ["helper", "caller"]);
    assert!(rig.cx.debug_bounds("stripe-Hierarchy").is_some(), "the right stripe shows the button once used");

    at(&mut rig, 0);
    let row = rig.cx.debug_bounds("hierarchy-row-caller").expect("the caller row").center();
    rig.cx.simulate_click(row, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 4, "the call site opens");
}
