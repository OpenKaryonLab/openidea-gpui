//! The hover waits 500 ms as web does.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::{Modifiers, MouseMoveEvent, TestAppContext};
use std::time::Duration;

#[gpui_kit::test]
fn hover_is_asked_after_half_a_second(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    let at = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(6..6)).unwrap().center());
    rig.cx.simulate_event(MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() });
    rig.cx.executor().advance_clock(Duration::from_millis(300));
    rig.cx.run_until_parked();
    assert_eq!(rig.asked("textDocument/hover"), 0);
    let r = &mut rig;
    r.until("the hover", |cx| {
        cx.executor().advance_clock(Duration::from_millis(250));
        true
    });
    let mut waited = 0;
    while rig.asked("textDocument/hover") == 0 && waited < 500 {
        rig.cx.executor().advance_clock(Duration::from_millis(20));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
        waited += 1;
    }
    assert_eq!(rig.asked("textDocument/hover"), 1);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_file_opened_through_a_link_to_the_project_is_the_projects_file_to_its_language_server(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let link = rig.dir.path().join("link");
    std::os::unix::fs::symlink(rig.project(), &link).unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(link.join("a.fk"), None, window, cx)));
    let log = rig.dir.path().join("fake_ls.log");
    rig.until_clocked("the server to be asked", |_| common::asked_in(&log, "textDocument/inlayHint") > 0);
    // rust-analyzer gives nothing for a file outside the crate it loaded from the project's real folder.
    let asked = std::fs::read_to_string(&log).unwrap();
    let real = std::fs::canonicalize(rig.project()).unwrap().join("a.fk");
    let hints = asked.lines().find(|l| l.starts_with("textDocument/inlayHint")).unwrap();
    assert!(hints.contains(&format!("file://{}", real.display())), "{hints}");

    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.settle(Duration::from_millis(300));
    let tabs = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len());
    assert_eq!(tabs, 1, "one tab by either path");
}

fn type_paren_after_setting(cx: &mut TestAppContext, key: &str, value: &str) -> Rig {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"run\n")]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        key.into(),
        value.into(),
    )
    .unwrap();
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_cursor_position(gpui_kit::component::input::Position::new(0, 3), window, cx);
            s.focus(window, cx);
        })
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_input("(");
    rig
}

#[gpui_kit::test]
fn the_parameter_info_delay_setting_sets_when_the_popup_is_asked(cx: &mut TestAppContext) {
    let mut rig = type_paren_after_setting(cx, "editor.completion.parameterInfoDelay", "100");
    rig.cx.executor().advance_clock(Duration::from_millis(50));
    rig.cx.run_until_parked();
    assert_eq!(rig.asked("textDocument/signatureHelp"), 0);
    let log = rig.dir.path().join("fake_ls.log");
    rig.until_clocked("the signature help request", |_| {
        std::fs::read_to_string(&log).unwrap_or_default().lines().any(|l| l.starts_with("textDocument/signatureHelp"))
    });
    assert_eq!(rig.asked("textDocument/signatureHelp"), 1);
}

#[gpui_kit::test]
fn parameter_info_off_asks_nothing_after_a_paren(cx: &mut TestAppContext) {
    let rig = type_paren_after_setting(cx, "editor.completion.parameterInfo", "false");
    for _ in 0..30 {
        rig.cx.executor().advance_clock(Duration::from_millis(50));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(rig.asked("textDocument/signatureHelp"), 0);
}

#[gpui_kit::test]
fn a_quick_fix_key_closes_the_hover(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let hover = lsp_types::Hover {
        contents: lsp_types::HoverContents::Scalar(lsp_types::MarkedString::String("x".into())),
        range: None,
    };
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.present_hover(4..9, hover, cx);
            s.focus(window, cx);
        })
    });
    assert!(state.read_with(&rig.cx, |s, _| s.hover_popover().is_some()));
    rig.cx.simulate_keystrokes("alt-shift-enter");
    rig.cx.run_until_parked();
    assert!(state.read_with(&rig.cx, |s, _| s.hover_popover().is_none()));
}

#[gpui_kit::test]
fn a_hover_does_not_stay_on_a_tab_that_was_left(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let other = 2;\n")]);
    for name in ["a.fk", "b.fk"] {
        let file = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = rig.ws.clone();
        let want = if name == "a.fk" { 1 } else { 2 };
        rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == want));
    }
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    editors.update(&mut rig.cx, |e, cx| e.activate(0, cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let hover = lsp_types::Hover {
        contents: lsp_types::HoverContents::Scalar(lsp_types::MarkedString::String("x".into())),
        range: None,
    };
    state.update(&mut rig.cx, |s, cx| s.present_hover(4..9, hover, cx));
    assert!(state.read_with(&rig.cx, |s, _| s.hover_popover().is_some()));
    editors.update(&mut rig.cx, |e, cx| e.activate(1, cx));
    rig.cx.run_until_parked();
    assert!(state.read_with(&rig.cx, |s, _| s.hover_popover().is_none()));
}

#[gpui_kit::test]
fn a_right_click_closes_the_hover_popup(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    let hover = lsp_types::Hover {
        contents: lsp_types::HoverContents::Scalar(lsp_types::MarkedString::String("documentation".into())),
        range: None,
    };
    rig.cx.update(|_, cx| {
        state.update(cx, |s, cx| {
            s.set_selected_range(14..14, cx);
            s.present_hover(4..9, hover, cx)
        })
    });
    assert!(state.read_with(&rig.cx, |s, _| s.hover_popover().is_some()));
    let at = state.read_with(&rig.cx, |s, _| {
        s.range_to_bounds(&(13..13)).unwrap().center() + gpui_kit::point(gpui_kit::px(150.), gpui_kit::px(0.))
    });
    rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    assert!(state.read_with(&rig.cx, |s, _| s.hover_popover().is_none()));
}
