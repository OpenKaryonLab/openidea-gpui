//! Quick Lists: put together in Settings, opened by their shortcut, the picked action runs.
mod common;

use gpui_kit::{AppContext as _, Focusable as _, TestAppContext};
use ide_gpui::settings::pages::quick_lists::QuickListsView;
use ide_gpui::settings::{Draft, SettingsView};
use serde_json::json;

#[gpui_kit::test]
fn a_list_from_settings_opens_by_its_shortcut_and_runs_the_picked_action(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let settings = rig.cx.update(|window, cx| cx.new(|cx| SettingsView::new(backend, window, cx)));
    let draft = settings.read_with(&rig.cx, |v, _| v.draft.clone());
    let d = draft.clone();
    let view = rig.cx.update(|window, cx| cx.new(|cx| QuickListsView::new(d, window, cx)));
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.add(window, cx);
            v.add_action("toolwindow.problems", cx);
            v.add_action("-", cx);
            v.add_action("navigate.gotoLine", cx);
            v.add_action("toolwindow.hideAll", cx);
            v.move_action(3, -1, cx);
        })
    });
    let list = view.read_with(&rig.cx, |v, cx| v.lists(cx)).remove(0);
    assert_eq!(list.actions, ["toolwindow.problems", "-", "toolwindow.hideAll", "navigate.gotoLine"]);
    rig.cx.update(|_, cx| {
        let keys = json!({ format!("quickList.{}", list.id): ["Ctrl+Alt+F8"] });
        draft.update(cx, |d, cx| d.set("keymapOverrides", keys, ide_gpui::settings::PageScope::Global, cx))
    });
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("Apply", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));

    let shown = |rig: &common::Rig| rig.ws.read_with(&rig.cx, |w, _| w.shown_tools());
    assert!(!shown(&rig).is_empty());
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| {
        let focus = ws.read(cx).focus_handle(cx);
        window.focus(&focus, cx)
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("ctrl-alt-f8");
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("quick-list-popup-1").is_some(), "the shortcut opens the list");
    rig.cx.simulate_keystrokes("h i d e enter");
    rig.cx.run_until_parked();
    assert!(shown(&rig).is_empty(), "the picked action ran");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("quick-list-popup-1").is_none(), "and the list closed");
}
