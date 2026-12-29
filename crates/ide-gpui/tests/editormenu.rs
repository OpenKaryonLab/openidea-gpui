//! The right-click menu of the editor text is drawn by the app, in the web's order, and runs its items.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{ClipboardItem, Focusable, Modifiers, MouseButton, TestAppContext};
use ide_gpui::editor::DocView;

fn open(rig: &mut Rig, name: &str) -> gpui_kit::Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn shown(rig: &mut Rig, selector: &'static str) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector)
}

#[gpui_kit::test]
fn a_right_click_on_the_text_opens_the_app_menu_and_paste_runs_from_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\ncd\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (row, code) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::FoldIcons).unwrap();
        (s.row_bounds(0).expect("laid out"), x + width)
    });
    let at = gpui_kit::point(code + gpui_kit::px(40.), row.center().y);
    rig.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("X".into())));

    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    assert!(shown(&mut rig, "editor-menu-0").is_some(), "the menu is drawn in the window");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "ab\ncd\n");

    rig.cx.simulate_keystrokes("p enter");
    rig.cx.run_until_parked();
    assert!(shown(&mut rig, "editor-menu-0").is_none(), "Enter closes it");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "abX\ncd\n", "Paste ran at the caret the click placed");
}

#[gpui_kit::test]
fn keys_the_menu_does_not_handle_do_not_edit_the_text_behind_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\ncd\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (row, code) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::FoldIcons).unwrap();
        (s.row_bounds(0).expect("laid out"), x + width)
    });
    let at = gpui_kit::point(code + gpui_kit::px(40.), row.center().y);
    rig.cx.simulate_keystrokes("cmd-a");
    // Skip only shortcuts handled by the menu on this platform.
    let handled = |keys: &&str| common::UNDO.starts_with("cmd-") && ["cmd-x", "cmd-v"].contains(keys);
    let keys = ["backspace", "delete", "cmd-x", "alt-backspace", "cmd-backspace", "cmd-v", "pageup"];
    for keys in keys.into_iter().filter(|k| !handled(k)) {
        rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        assert!(shown(&mut rig, "editor-menu-0").is_some(), "the menu is drawn");
        rig.cx.simulate_keystrokes(keys);
        rig.cx.run_until_parked();
        assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "ab\ncd\n", "{keys} left the text alone");
        rig.cx.simulate_keystrokes("escape");
        rig.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn the_menu_shows_the_shortcut_of_each_item_that_has_one(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\ncd\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    let focus = rig.cx.update(|_, cx| state.read(cx).focus_handle(cx));
    let label = |rig: &mut Rig, action: &dyn gpui_kit::Action| {
        rig.cx.update(|window, _| ide_gpui::ctxmenu::shortcut(window, action, Some(&focus)))
    };
    let paste = if cfg!(target_os = "macos") { "⌘V" } else { "Ctrl+V" };
    assert_eq!(label(&mut rig, &gpui_kit::component::input::Paste).as_deref(), Some(paste));
    let outside =
        rig.cx.update(|window, _| ide_gpui::ctxmenu::shortcut(window, &gpui_kit::component::input::Paste, None));
    assert_eq!(outside, None, "the lookup without the editor's focus finds nothing, which hid the hints");
}

fn right_click_text(rig: &mut Rig, view: &gpui_kit::Entity<DocView>) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (row, code) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::FoldIcons).unwrap();
        (s.row_bounds(0).expect("laid out"), x + width)
    });
    let at = gpui_kit::point(code + gpui_kit::px(40.), row.center().y);
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
}

fn open_fk(rig: &mut Rig) -> gpui_kit::Entity<DocView> {
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

#[gpui_kit::test]
fn generate_and_refactor_items_list_only_their_own_server_actions(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let view = open_fk(&mut rig);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let titles = |rig: &Rig| {
        state.read_with(&rig.cx, |s, _| {
            s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect::<Vec<_>>()
        })
    };
    right_click_text(&mut rig, &view);
    rig.cx.simulate_keystrokes("g e n e r a t e enter");
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    assert_eq!(titles(&rig), ["Generate getters"]);
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();

    right_click_text(&mut rig, &view);
    rig.cx.simulate_keystrokes("r e f a c enter enter");
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    assert_eq!(titles(&rig), ["Extract function"]);
}

#[gpui_kit::test]
fn safe_delete_removes_an_unused_declaration_and_asks_before_deleting_a_used_one(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"fn alpha() {}\n\nfn beta() {}\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open_fk(&mut rig);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let v = view.clone();
    rig.until("the outline", move |cx| v.read_with(cx, |v, _| !v.decor.outline.is_empty()));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let text = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.text(cx));

    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(gpui_kit::component::input::Position::new(2, 4), window, cx);
    });
    rig.cx.simulate_keystrokes("cmd-delete");
    rig.cx.run_until_parked();
    overlay.read_with(&rig.cx, |o, _| assert!(o.title().is_some_and(|t| t.contains("Safe Delete"))));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("OK", window, cx)));
    rig.until("the usages question", |cx| overlay.read_with(cx, |o, _| o.labels().contains(&"Delete Anyway")));
    assert!(text(&rig).contains("fn beta"), "a used declaration stays until the user insists");
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Delete Anyway", window, cx)));
    rig.until("the deletion", |cx| !view.read_with(cx, |v, cx| v.text(cx)).contains("beta"));
    assert_eq!(text(&rig), "fn alpha() {}\n");
}

#[gpui_kit::test]
fn releasing_the_dragged_right_button_over_a_row_runs_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\ncd\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (row, code) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::FoldIcons).unwrap();
        (s.row_bounds(0).expect("laid out"), x + width)
    });
    let at = gpui_kit::point(code + gpui_kit::px(40.), row.center().y);
    rig.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("X".into())));
    let paste = ide_gpui::ctxmenu::entries(false, false, false)
        .iter()
        .filter(|e| matches!(e, ide_gpui::ctxmenu::Entry::Item(..)))
        .position(|e| e.label() == Some("Paste"))
        .unwrap();
    let paste: &'static str = Box::leak(format!("editor-menu-{paste}").into_boxed_str());
    let drag = |rig: &mut Rig, to: Option<&'static str>| {
        rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        let to = match to {
            Some(row) => shown(rig, row).expect("the row is drawn").center(),
            None => {
                assert!(shown(rig, "editor-menu-0").is_some());
                gpui_kit::point(at.x - gpui_kit::px(20.), at.y)
            }
        };
        rig.cx.simulate_mouse_move(to, Some(MouseButton::Right), Modifiers::none());
        rig.cx.simulate_mouse_up(to, MouseButton::Right, Modifiers::none());
        assert!(shown(rig, "editor-menu-0").is_none(), "the menu is closed");
    };
    drag(&mut rig, None);
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "ab\ncd\n", "released outside, nothing runs");
    drag(&mut rig, Some(paste));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "abX\ncd\n");
}
