//! A read-only tab refuses typing, paste and Enter after it was drawn, and takes them again once unlocked.

mod common;

use common::rig_with;
use gpui_kit::{ClipboardItem, TestAppContext};

#[gpui_kit::test]
fn a_read_only_tab_keeps_its_text_after_a_frame_and_unlocking_makes_it_editable(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.set_read_only(true, cx);
            v.state.update(cx, |s, cx| s.set_selected_range(0..0, cx));
            v.request_focus(cx);
        });
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();

    rig.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("P".into())));
    rig.cx.simulate_input("x");
    rig.cx.simulate_keystrokes("cmd-v enter backspace");
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "ab\n");
    assert!(!view.read_with(&rig.cx, |v, _| v.is_dirty()));

    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.set_read_only(false, cx));
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_input("x");
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "xab\n");
    assert!(view.read_with(&rig.cx, |v, _| v.is_dirty()));
}
