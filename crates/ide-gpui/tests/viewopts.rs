//! View options: editor font zoom and soft wrap following the settings.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, point, px};
use ide_gpui::editor::DocView;

fn open(rig: &mut Rig, name: &str, tabs: usize) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == tabs));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

#[gpui_kit::test]
fn zoom_changes_the_row_height_of_open_editors(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn main() {}\n")]);
    let view = open(&mut rig, "a.rs", 1);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let before = state.read_with(&rig.cx, |s, _| s.line_height());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.zoom_editors(4, cx)));
    rig.cx.run_until_parked();
    let after = state.read_with(&rig.cx, |s, _| s.line_height());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.zoom_editors(0, cx)));
    assert!(after > before, "{before:?} -> {after:?}");
}

#[gpui_kit::test]
fn a_settings_change_moves_soft_wrap_of_open_editors(cx: &mut TestAppContext) {
    let long = format!("{}\n", "word ".repeat(400));
    let mut rig = rig_with(cx, &[("a.md", long.as_bytes())]);
    let view = open(&mut rig, "a.md", 1);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    let rows = |rig: &mut Rig| state.read_with(&rig.cx, |s, _| s.display_map().wrap_row_count());
    assert!(rows(&mut rig) > 2, "{}", rows(&mut rig));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| {
        backend
            .call(cx, |host, w| async move {
                ide_host::ops::project::settings_set(
                    &host,
                    &w,
                    ide_workspace::SettingsScope::Global,
                    "editor.softWrap".into(),
                    "false".into(),
                )
                .map(drop)
            })
            .detach()
    });
    let s = state.clone();
    rig.until("wrap off", |cx| {
        cx.update(|window, _| window.refresh());
        s.read_with(cx, |s, _| s.display_map().wrap_row_count() <= 2)
    });
}

#[gpui_kit::test]
fn the_ide_zoom_zooms_the_window_and_hand_edited_values_are_clamped(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn main() {}\n")]);
    let zoom = |rig: &mut Rig| rig.cx.update(|window, _| (window.ui_zoom(), window.viewport_size().width));
    let (one, width) = zoom(&mut rig);
    assert_eq!(one, 1.);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.zoom_ide(1, window, cx)));
    let (up, narrower) = zoom(&mut rig);
    assert_eq!(up, 1.1);
    assert!(narrower < width, "{narrower:?} {width:?}");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.zoom_ide(0, window, cx)));
    assert_eq!(zoom(&mut rig), (1., width));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.zoom_ide(1, window, cx)));
    rig.cx.simulate_mouse_move(point(px(110.), px(66.)), None, Default::default());
    assert_eq!(rig.cx.update(|window, _| window.mouse_position()), point(px(100.), px(60.)));
    rig.cx.simulate_event(gpui_kit::ScrollEvent {
        position: point(px(220.), px(132.)),
        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-11.))),
        ..Default::default()
    });
    assert_eq!(rig.cx.update(|window, _| window.mouse_position()), point(px(200.), px(120.)));
    // An event GPUI makes itself is already in the zoomed space.
    rig.cx.update(|window, cx| {
        let moved = gpui_kit::MouseMoveEvent { position: point(px(30.), px(40.)), ..Default::default() };
        window.dispatch_event(gpui_kit::PlatformInput::MouseMove(moved), cx);
        assert_eq!(window.mouse_position(), point(px(30.), px(40.)));
    });
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.zoom_ide(0, window, cx)));

    let hand_edited = ide_core::settings::AppearanceSettings { zoom: 1000, ..Default::default() };
    assert_eq!(ide_gpui::theme::Setting::from(&hand_edited).zoom, 300);
    let hand_edited = ide_core::settings::AppearanceSettings { zoom: 5, ..Default::default() };
    let setting = ide_gpui::theme::Setting::from(&hand_edited);
    assert_eq!(setting.zoom, 50);
    rig.cx.cx.update(|cx| ide_gpui::theme::set_setting(setting, false, cx));
    assert_eq!(zoom(&mut rig).0, 0.5);
    rig.cx.cx.update(|cx| ide_gpui::theme::set_setting(Default::default(), false, cx));
}

#[gpui_kit::test]
fn code_vision_flips_in_the_project_that_turns_it_off(cx: &mut TestAppContext) {
    use ide_workspace::SettingsScope::Project;
    let mut rig = rig_with(cx, &[("a.rs", b"fn main() {}\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (host, window) = (backend.host.clone(), backend.window.clone());
    let on = move || ide_host::ops::project::settings_get(&host, &window).editor.inlay.code_vision;
    let set = |scope, value: &str| {
        ide_host::ops::project::settings_set(
            &backend.host,
            &backend.window,
            scope,
            "editor.inlay.codeVision".into(),
            value.into(),
        )
        .unwrap();
    };
    set(Project, "false");
    assert!(!on());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_code_vision(cx)));
    let check = on.clone();
    rig.until("Code Vision on in the project", move |_| check());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_code_vision(cx)));
    let check = on.clone();
    rig.until("Code Vision off again", move |_| !check());
}

#[gpui_kit::test]
fn the_inlay_hints_action_flips_the_setting(cx: &mut TestAppContext) {
    use gpui_kit::Action as _;
    let mut rig = rig_with(cx, &[("a.rs", b"fn main() {}\n")]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let on = move || ide_host::ops::project::settings_get(&backend.host, &backend.window).editor.inlay_hints;
    assert!(on());
    for want in [false, true] {
        rig.cx.update(|window, cx| window.dispatch_action(ide_gpui::viewopts::ToggleInlayHints.boxed_clone(), cx));
        let check = on.clone();
        rig.until("the setting", move |_| check() == want);
    }
}

#[gpui_kit::test]
fn the_arrow_at_the_last_line_of_a_block_collapses_it(cx: &mut TestAppContext) {
    use gpui_kit::component::input::GutterColumn;
    let mut rig = rig_with(cx, &[("a.rs", b"fn outer() {\n    if true {\n        one();\n    }\n}\n\nfn b() {}\n")]);
    let view = open(&mut rig, "a.rs", 1);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    rig.until("the folds", |cx| {
        cx.update(|window, _| window.refresh());
        s.read_with(cx, |s, _| s.fold_ending_at(3) == Some(1) && s.fold_ending_at(4) == Some(0))
    });
    assert_eq!(state.read_with(&rig.cx, |s, _| s.fold_ending_at(6)), None, "one line has nothing to collapse");
    let at = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(GutterColumn::FoldIcons).unwrap();
        let last = s.text().to_string().find("\n}").unwrap() + 1;
        point(x + width / 2., s.range_to_bounds(&(last..last)).unwrap().center().y)
    });
    rig.cx.simulate_mouse_move(at, None, Modifiers::none());
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(state.read_with(&rig.cx, |s, _| s.fold_ending_at(4)), None, "the block is collapsed");
    assert!(state.read_with(&rig.cx, |s, _| s.display_map().is_folded_at(0)));
}
