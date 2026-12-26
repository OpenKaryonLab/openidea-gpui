//! The header of a tool window: the Options menu, double click maximizes, middle click hides.

mod common;

use common::rig;
use gpui_kit::{Focusable as _, Modifiers, MouseButton, MouseDownEvent, TestAppContext, point, px};
use ide_gpui::workspace::ToolId;

fn header_at(rig: &mut common::Rig) -> gpui_kit::Point<gpui_kit::Pixels> {
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Terminal, cx)));
    rig.cx.run_until_parked();
    let island = rig.cx.debug_bounds("island-Terminal").expect("the Terminal window");
    island.origin + point(px(60.), px(12.))
}

fn press(rig: &mut common::Rig, at: gpui_kit::Point<gpui_kit::Pixels>, button: MouseButton, clicks: usize) {
    rig.cx.simulate_event(MouseDownEvent {
        position: at,
        button,
        modifiers: Modifiers::none(),
        click_count: clicks,
        first_mouse: false,
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_double_click_on_the_header_maximizes_and_the_options_menu_restores(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let at = header_at(&mut rig);
    press(&mut rig, at, MouseButton::Left, 2);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.maximized()), Some(ToolId::Terminal));
    let options = rig.cx.debug_bounds("options-Terminal").expect("the Options button");
    rig.cx.simulate_click(options.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let restore = rig.cx.debug_bounds("tool-options-menu-0").expect("the Restore Size row");
    rig.cx.simulate_click(restore.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.maximized()), None);
}

#[gpui_kit::test]
fn a_middle_click_on_the_header_hides_the_window(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let at = header_at(&mut rig);
    press(&mut rig, at, MouseButton::Middle, 1);
    assert!(rig.cx.debug_bounds("island-Terminal").is_none());
}

#[gpui_kit::test]
fn cmd_3_shows_find_and_cmd_0_shows_commit_and_the_tooltips_carry_the_keys(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-3");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("island-Find").is_some());
    rig.cx.simulate_keystrokes("cmd-0");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("island-Commit").is_some());
    let keys = |tool: ToolId, cx: &gpui_kit::App| ide_gpui::ctxmenu::keys(tool.action().unwrap().as_ref(), cx).unwrap();
    let shown = rig.cx.update(|_, cx| [ToolId::Search, ToolId::Commit, ToolId::Terminal].map(|t| keys(t, cx)));
    let expected = if cfg!(target_os = "macos") {
        ["\u{2318}3", "\u{2318}0", "\u{2325}F12"]
    } else {
        ["Alt+3", "Alt+0", "Alt+F12"]
    };
    assert_eq!(shown, expected);
}

#[gpui_kit::test]
fn a_tool_key_gives_the_tool_window_the_focus(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let path = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let focused = |rig: &mut common::Rig| rig.cx.update(|window, cx| tree.focus_handle(cx).is_focused(window));
    assert!(!focused(&mut rig));
    rig.cx.simulate_keystrokes("cmd-1");
    rig.cx.run_until_parked();
    assert!(focused(&mut rig), "cmd-1 focuses the Project tree");
}

/// The kit's fields, check boxes and buttons take the colour of controls, not the one of the frame behind the islands.
#[gpui_kit::test]
fn fields_and_buttons_have_the_colour_of_controls_in_every_theme(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme as _;
    let mut rig = rig(cx);
    for theme in ["light", "dark", "solarized-light"] {
        rig.cx.update(|_, cx| {
            let setting = ide_gpui::theme::Setting { theme: theme.into(), ..Default::default() };
            ide_gpui::theme::set_setting(setting, false, cx);
            assert_eq!(cx.theme().input_background(), ide_gpui::theme::palette(cx).control, "{theme}");
            assert_eq!(cx.theme().button, ide_gpui::theme::palette(cx).control, "{theme}");
            assert_eq!(cx.theme().secondary_active, ide_gpui::theme::palette(cx).selected, "toggled on in {theme}");
        });
    }
}
