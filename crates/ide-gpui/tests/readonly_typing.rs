//! A read-only tab refuses typing, paste and Enter after it was drawn, still takes what the host patches in, and
//! takes edits again once unlocked.

mod common;

use common::{Rig, rig_fake, rig_with};
use gpui_kit::{ClipboardItem, Entity, Modifiers, TestAppContext};
use ide_gpui::editor::DocView;

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn lock(rig: &mut Rig, view: &Entity<DocView>) {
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
}

fn text(rig: &Rig, view: &Entity<DocView>) -> String {
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn a_read_only_tab_keeps_its_text_after_a_frame_and_unlocking_makes_it_editable(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\n")]);
    let view = open(&mut rig, "a.txt");
    lock(&mut rig, &view);

    rig.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("P".into())));
    rig.cx.simulate_input("x");
    rig.cx.simulate_keystrokes("secondary-v enter backspace");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &view), "ab\n");
    assert!(!view.read_with(&rig.cx, |v, _| v.is_dirty()));

    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.set_read_only(false, cx));
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_input("x");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &view), "xab\n");
    assert!(view.read_with(&rig.cx, |v, _| v.is_dirty()));
}

#[gpui_kit::test]
fn a_file_rewritten_on_disk_shows_in_a_locked_tab_and_is_not_written_back(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"old\n")]);
    let view = open(&mut rig, "a.txt");
    lock(&mut rig, &view);

    std::fs::write(rig.project().join("a.txt"), "brand new\n").unwrap();
    rig.until("the new text", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "brand new\n");
    let end = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    rig.until("the time to pass", |_| std::time::Instant::now() >= end);
    assert_eq!(text(&rig, &view), "brand new\n");
    assert!(!view.read_with(&rig.cx, |v, _| v.is_dirty()));
    assert_eq!(std::fs::read_to_string(rig.project().join("a.txt")).unwrap(), "brand new\n");
}

#[gpui_kit::test]
fn unlocking_through_the_status_bar_unlocks_the_split_mirror_too(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\n")]);
    let first = open(&mut rig, "a.txt");
    rig.cx.update(|window, cx| {
        first.update(cx, |v, cx| v.request_focus(cx));
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(ide_gpui::workspace::SplitRight);
    let ws = rig.ws.clone();
    rig.until("two views", |cx| {
        ws.read_with(cx, |w, cx| {
            let shown = w.editors().read(cx).shown();
            shown.len() == 2 && shown[0] != shown[1]
        })
    });
    let both = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).shown());
    assert_ne!(both[0], both[1]);
    for v in &both {
        lock(&mut rig, v);
    }
    let bounds = rig.cx.debug_bounds("status-read-only").expect("the lock in the status bar");
    rig.cx.simulate_click(bounds.center(), Modifiers::none());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Make Writable", window, cx)));
    rig.until("both unlocked", |cx| both.iter().all(|v| v.read_with(cx, |v, _| !v.read_only)));

    let (typed, other) = (&both[1], &both[0]);
    let state = typed.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("X".to_owned(), window, cx)));
    rig.until("both show it", |cx| {
        typed.read_with(cx, |v, cx| v.text(cx)) == "Xab\n" && other.read_with(cx, |v, cx| v.text(cx)) == "Xab\n"
    });
}

#[gpui_kit::test]
fn enter_runs_and_escape_closes_the_context_actions_of_a_read_only_tab(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let view = open(&mut rig, "a.fk");
    rig.cx.run_until_parked();
    lock(&mut rig, &view);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let popup = |rig: &mut Rig| {
        rig.cx.simulate_keystrokes("alt-enter");
        rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    };
    popup(&mut rig);
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(!state.read_with(&rig.cx, |s, _| s.code_action_menu_state().open), "Escape closes the list");
    popup(&mut rig);
    rig.cx.simulate_keystrokes("enter");
    rig.until("the list to close", |cx| !state.read_with(cx, |s, _| s.code_action_menu_state().open));
}
