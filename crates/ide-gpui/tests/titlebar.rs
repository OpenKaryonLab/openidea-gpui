//! The title bar widgets open the popups the web ones have.

mod common;

use common::rig;
use gpui_kit::{Modifiers, TestAppContext};
use ide_gpui::workspace::Workspace;

#[gpui_kit::test]
fn the_project_widget_opens_its_popup_and_new_window_opens_a_window(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let widget = rig.ws.read_with(&rig.cx, |w, _| w.project_widget().clone());
    let button = rig.cx.debug_bounds("project-widget").expect("the project widget");
    rig.cx.simulate_click(button.center(), Modifiers::default());
    assert!(widget.read_with(&rig.cx, |w, _| w.is_open()));
    rig.cx.run_until_parked();
    let before = rig.cx.update(|_, cx| Workspace::open_windows(cx).len());
    let row = rig.cx.debug_bounds("project-new-window").expect("the New Window row");
    rig.cx.simulate_click(row.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(!widget.read_with(&rig.cx, |w, _| w.is_open()));
    assert_eq!(rig.cx.update(|_, cx| Workspace::open_windows(cx).len()), before + 1);
}

#[gpui_kit::test]
fn the_run_chooser_and_more_menu_open_as_popups(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    let chooser = rig.cx.debug_bounds("run-chooser").expect("the chooser");
    rig.cx.simulate_click(chooser.center(), Modifiers::default());
    assert!(bar.read_with(&rig.cx, |b, _| b.menu_open()));
    rig.cx.run_until_parked();
    let more = rig.cx.debug_bounds("run-more").expect("the more button");
    rig.cx.simulate_click(more.center(), Modifiers::default());
    assert!(bar.read_with(&rig.cx, |b, _| b.menu_open()));
}

#[gpui_kit::test]
fn the_window_has_one_transparent_bar_that_leaves_room_for_the_traffic_lights(cx: &mut TestAppContext) {
    let options = ide_gpui::titlebar::window_options(gpui_kit::Bounds::default());
    let bar = options.titlebar.expect("title bar options");
    assert!(bar.appears_transparent && bar.traffic_light_position.is_some());
    assert!(options.app_owns_titlebar_drag);

    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let widget = rig.cx.debug_bounds("project-widget").expect("the project widget");
    let lights = cfg!(target_os = "macos");
    assert_eq!(widget.origin.x >= gpui_kit::px(80.), lights, "{:?}", widget.origin);
    rig.cx.update(|window, _| window.toggle_fullscreen());
    rig.cx.run_until_parked();
    let widget = rig.cx.debug_bounds("project-widget").expect("the project widget");
    assert!(widget.origin.x < gpui_kit::px(80.), "no gap for the lights in full screen: {:?}", widget.origin);
}

#[gpui_kit::test]
fn the_build_button_left_of_the_run_widget_starts_a_build(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let build = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    let button = rig.cx.debug_bounds("title-build").expect("the build button");
    assert!(button.center().x < rig.cx.debug_bounds("run-chooser").expect("the chooser").center().x);
    rig.cx.simulate_click(button.center(), Modifiers::default());
    rig.until("the build to start", |cx| build.read_with(cx, |b, _| b.is_running() || b.status().is_some()));
}

#[gpui_kit::test]
fn the_gear_menu_switches_the_theme_and_stores_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let dark = |rig: &mut common::Rig| rig.cx.update(|_, cx| cx.global::<ide_gpui::theme::Setting>().is_dark(false));
    let before = dark(&mut rig);
    let other = if before { "gear-menu-0-0" } else { "gear-menu-0-1" };
    let gear = rig.cx.debug_bounds("title-gear").expect("the gear button");
    rig.cx.simulate_click(gear.center(), Modifiers::default());
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.gear_open()));
    rig.cx.run_until_parked();
    let sub = rig.cx.debug_bounds("gear-menu-sub-0").expect("the Theme row");
    rig.cx.simulate_mouse_move(sub.center(), None, Modifiers::default());
    rig.cx.run_until_parked();
    let item = rig.cx.debug_bounds(other).expect("the theme row");
    rig.cx.simulate_click(item.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert_ne!(dark(&mut rig), before);
    let want = if before { "light" } else { "dark" };
    rig.until("the stored theme", |cx| {
        cx.update(|_, cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| a.theme == want))
    });
}

#[gpui_kit::test]
fn the_run_chooser_ends_with_edit_configurations(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.run_until_parked();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    let chooser = rig.cx.debug_bounds("run-chooser").expect("the chooser");
    rig.cx.simulate_click(chooser.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("run-edit-configs").expect("the Edit Configurations row");
    rig.cx.simulate_click(row.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(!bar.read_with(&rig.cx, |b, _| b.menu_open()));
    assert!(bar.read_with(&rig.cx, |b, _| b.form().is_some()), "the dialog opened");
}

#[gpui_kit::test]
fn the_theme_submenu_stays_inside_the_window(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let gear = rig.cx.debug_bounds("title-gear").expect("the gear button");
    rig.cx.simulate_click(gear.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let sub = rig.cx.debug_bounds("gear-menu-sub-0").expect("the Theme row");
    rig.cx.simulate_mouse_move(sub.center(), None, Modifiers::default());
    rig.cx.run_until_parked();
    let item = rig.cx.debug_bounds("gear-menu-0-0").expect("the theme row");
    let width = rig.cx.update(|window, _| window.viewport_size().width);
    assert!(item.right() <= width, "{item:?} in {width:?}");
}

#[gpui_kit::test]
fn the_theme_submenu_checks_the_current_theme(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let dark = rig.cx.update(|_, cx| cx.global::<ide_gpui::theme::Setting>().is_dark(false));
    let gear = rig.cx.debug_bounds("title-gear").expect("the gear button");
    rig.cx.simulate_click(gear.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let sub = rig.cx.debug_bounds("gear-menu-sub-0").expect("the Theme row");
    rig.cx.simulate_mouse_move(sub.center(), None, Modifiers::default());
    rig.cx.run_until_parked();
    let (now, other) = if dark {
        ("gear-menu-0-1-check", "gear-menu-0-0-check")
    } else {
        ("gear-menu-0-0-check", "gear-menu-0-1-check")
    };
    assert!(rig.cx.debug_bounds(now).is_some(), "the current theme has a check");
    assert!(rig.cx.debug_bounds(other).is_none());
}

#[gpui_kit::test]
fn hovering_a_gear_row_swaps_the_open_submenu(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let gear = rig.cx.debug_bounds("title-gear").expect("the gear button");
    rig.cx.simulate_click(gear.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let theme = rig.cx.debug_bounds("gear-menu-sub-0").expect("the Theme row");
    rig.cx.simulate_mouse_move(theme.center(), None, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gear-menu-0-0").is_some());
    let toolbar = rig.cx.debug_bounds("gear-menu-sub-1").expect("the toolbar row");
    rig.cx.simulate_mouse_move(toolbar.center(), None, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("gear-menu-0-0").is_none(), "Theme closed");
    assert!(rig.cx.debug_bounds("gear-menu-1-10").is_some(), "Customize Main Toolbar opened");
}

/// A project whose Build Project fails while `fail` stands beside it, and else succeeds.
fn script_project(cx: &mut TestAppContext) -> common::Rig {
    let script = r#"{"name":"p","scripts":{"build":"node -e \"process.exit(require('fs').existsSync('fail')?1:0)\""}}"#;
    let mut rig = common::rig_with(cx, &[("package.json", script.as_bytes())]);
    rig.trust();
    rig
}

fn build_project(rig: &mut common::Rig) {
    let build = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    rig.cx.dispatch_action(ide_gpui::menus::BuildProject);
    rig.until("the build", |cx| build.read_with(cx, |b, _| !b.is_running() && b.outcome().is_some()));
    rig.cx.run_until_parked();
}

fn build_shown(rig: &common::Rig) -> bool {
    rig.ws.read_with(&rig.cx, |w, _| w.tool_shown(ide_gpui::workspace::ToolId::Build))
}

fn set_build(rig: &common::Rig, key: &str, value: &str) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let scope = ide_workspace::settings::SettingsScope::Global;
    let value = format!("{value:?}");
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), value).unwrap();
}

#[gpui_kit::test]
fn a_build_opens_its_window_only_when_it_fails_and_offers_its_output(cx: &mut TestAppContext) {
    let mut rig = script_project(cx);
    build_project(&mut rig);
    let build = rig.ws.read_with(&rig.cx, |w, _| w.build().clone());
    let outcome = build.read_with(&rig.cx, |b, _| b.outcome());
    assert_eq!(
        outcome.as_deref(),
        Some("Finished"),
        "{:?}",
        build.read_with(&rig.cx, |b, _| b.status().map(str::to_owned))
    );
    assert!(!build_shown(&rig), "a build that succeeds stays in the background");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let show = overlay.read_with(&rig.cx, |o, _| {
        let entry = o.log().last().expect("the notification");
        entry.actions.iter().find(|(label, _)| *label == "Show Build").expect("Show Build").1.clone()
    });
    rig.cx.update(|window, cx| show(window, cx));
    rig.cx.run_until_parked();
    assert!(build_shown(&rig));

    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(ide_gpui::workspace::ToolId::Build, cx)));
    std::fs::write(rig.project().join("fail"), "").unwrap();
    build_project(&mut rig);
    assert!(build_shown(&rig), "a failure opens the window");
}

#[gpui_kit::test]
fn the_saved_choice_of_when_the_build_window_opens_wins(cx: &mut TestAppContext) {
    let mut rig = script_project(cx);
    set_build(&rig, "build.openToolWindow", "always");
    build_project(&mut rig);
    assert!(build_shown(&rig), "always: opened by a build that succeeds");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(ide_gpui::workspace::ToolId::Build, cx)));

    set_build(&rig, "build.openToolWindow", "never");
    std::fs::write(rig.project().join("fail"), "").unwrap();
    build_project(&mut rig);
    assert!(!build_shown(&rig), "never: closed even after a failure");
}
