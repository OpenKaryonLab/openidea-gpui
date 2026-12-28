//! A quick fix chosen from the lightbulb list is applied once, as one undo step.

mod common;

use common::rig_fake;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn alt_enter_then_enter_applies_the_fix_once_and_undoes_in_one_step(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = |cx: &gpui_kit::VisualTestContext| view.read_with(cx, |v, cx| v.text(cx));
    rig.cx.simulate_keystrokes("alt-enter");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    rig.cx.simulate_keystrokes("enter");
    rig.until("the fix", |cx| text(cx) == "_let value = 1;\n");
    let end = std::time::Instant::now() + std::time::Duration::from_millis(500);
    rig.until("the time to pass", |_| std::time::Instant::now() >= end);
    assert_eq!(text(&rig.cx), "_let value = 1;\n");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo", |cx| text(cx) == "let value = 1;\n");
    let end = std::time::Instant::now() + std::time::Duration::from_millis(300);
    rig.until("the time to pass", |_| std::time::Instant::now() >= end);
    assert_eq!(text(&rig.cx), "let value = 1;\n");
}

#[gpui_kit::test]
fn the_fix_list_is_a_ui_font_row_of_the_web_height(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("alt-enter");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("code-action-0").expect("the first row");
    assert_eq!(row.size.height, gpui_kit::px(24.));
}

#[gpui_kit::test]
fn the_fix_list_is_as_wide_as_its_longest_bold_title(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let item = |title: &str, preferred: bool| gpui_kit::component::input::CodeActionItem {
        provider_id: "t".into(),
        action: lsp_types::CodeAction { title: title.into(), is_preferred: Some(preferred), ..Default::default() },
    };
    let items = vec![item("Fix", false), item("Replace the whole expression with a constant", true)];
    state.update(&mut rig.cx, |s, cx| s.present_code_actions(items, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("code-action-0").expect("the first row");
    assert!(row.size.width > gpui_kit::px(250.), "{:?}", row.size.width);
}

#[gpui_kit::test]
fn alt_shift_enter_applies_the_preferred_fix_without_the_list(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.simulate_keystrokes("alt-shift-enter");
    rig.until("the fix", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "_let value = 1;\n");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    assert!(!state.read_with(&rig.cx, |s, _| s.code_action_menu_state().open));
}

/// Generate leaves its filter for the list it is about to open; a quick fix asked for before that takes none of it.
#[gpui_kit::test]
fn a_quick_fix_right_after_generate_is_a_quick_fix(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| {
        window.dispatch_action(Box::new(ide_gpui::lsp::GenerateCode), cx);
        window.dispatch_action(Box::new(ide_gpui::lsp::ApplyQuickFix), cx);
    });
    rig.until("the fix", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "_let value = 1;\n");
}

/// A chosen action that cannot run says so: the editor would only close the list.
#[gpui_kit::test]
fn an_action_that_fails_says_why(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("refused.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("refused.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    let mut asked = None::<std::time::Instant>;
    rig.until_clocked("the list", |cx| {
        if asked.is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(3)) {
            cx.simulate_keystrokes("alt-enter");
            asked = Some(std::time::Instant::now());
        }
        state.read_with(cx, |s, _| {
            let m = s.code_action_menu_state();
            m.open && m.items.iter().any(|i| i.action.title == "Refused fix")
        })
    });
    rig.cx.simulate_keystrokes("enter");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until_clocked("the reason", |cx| {
        overlay.read_with(cx, |o, _| {
            o.log().iter().any(|n| n.text.starts_with("Cannot apply \u{201c}Refused fix\u{201d}: no language server"))
        })
    });
}

/// WebStorm's intentions sit among the servers' actions and use the file's own indentation.
#[gpui_kit::test]
fn alt_enter_on_an_if_offers_the_javascript_intentions(cx: &mut TestAppContext) {
    let source = "function f(a) {\n    if (a && b) {\n        x();\n    }\n}\n";
    let mut rig = common::rig_with(cx, &[("a.ts", source.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.ts");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let caret = source.find("&&").unwrap();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("alt-enter");
    let titles = |cx: &gpui_kit::VisualTestContext| -> Vec<String> {
        state.read_with(cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect())
    };
    let wanted = "Split into 2 'if' statements";
    rig.until("the intentions", |cx| titles(cx).iter().any(|t| t == wanted));
    let morgan = titles(&rig.cx).iter().filter(|t| *t == "Replace '&&' with '||'").count();
    assert_eq!(morgan, 1, "{:?}", titles(&rig.cx));
    for _ in 0..titles(&rig.cx).iter().position(|t| t == wanted).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    let expected = "function f(a) {\n    if (a) {\n        if (b) {\n            x();\n        }\n    }\n}\n";
    rig.until("the split", |cx| view.read_with(cx, |v, cx| v.text(cx)) == expected);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo", |cx| view.read_with(cx, |v, cx| v.text(cx)) == source);
}
