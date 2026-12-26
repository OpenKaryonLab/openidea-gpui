//! Live and postfix templates through real keys: Tab on an abbreviation, the completion list, comments, undo.

mod common;

use common::{Rig, rig_fake_with, rig_with};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};
use std::time::Duration;

fn open(rig: &mut Rig) -> Entity<EditorState> {
    let file = rig.project().join("a.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    state
}

fn text(rig: &Rig, state: &Entity<EditorState>) -> (String, std::ops::Range<usize>) {
    state.read_with(&rig.cx, |s, _| (s.text().to_string(), s.selected_range()))
}

#[gpui_kit::test]
fn tab_expands_an_abbreviation_with_two_stops_and_undo_is_one_step(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("f n");
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(text(&rig, &state), ("fn () {\n    \n}".into(), 3..3));
    rig.cx.simulate_keystrokes("f o o");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(text(&rig, &state), ("fn foo() {\n    \n}".into(), 7..7));
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(text(&rig, &state).1, 15..15, "the last stop is $END$");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn undo_takes_the_whole_expansion_back(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("l o o p");
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(text(&rig, &state).0, "loop {\n    \n}");
    rig.cx.simulate_keystrokes(common::UNDO);
    assert_eq!(text(&rig, &state).0, "loop");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_comment_keeps_its_abbreviation(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"// loop")]);
    let state = open(&mut rig);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(0, 7), window, cx)
    });
    rig.cx.simulate_keystrokes("tab");
    assert!(!text(&rig, &state).0.contains("{\n"), "{:?}", text(&rig, &state));
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn postfix_tab_wraps_a_call_chain(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("i t e m s . i t e r ( ) . i f");
    // The list opens when the host answers, at any time; Tab belongs to the template only once it is closed.
    let s = state.clone();
    rig.until_clocked("the menu", move |cx| s.read_with(cx, |s, _| s.completion_menu_state().open));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.simulate_keystrokes("tab");
    let s = state.clone();
    rig.until_clocked("the expansion", move |cx| s.read_with(cx, |s, _| s.text() != "items.iter().if"));
    assert_eq!(text(&rig, &state), ("if items.iter() {\n    \n}".into(), 22..22));
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

fn type_postfix_key(rig: &mut Rig, state: &Entity<EditorState>) {
    rig.cx.simulate_keystrokes("i t e m s . i t e r ( ) . i f");
    let s = state.clone();
    rig.until_clocked("the menu", move |cx| s.read_with(cx, |s, _| s.completion_menu_state().open));
    rig.cx.simulate_keystrokes("escape");
}

#[gpui_kit::test]
fn a_key_typed_before_the_postfix_answer_drops_the_expansion_and_tab_indents(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    type_postfix_key(&mut rig, &state);
    rig.cx.simulate_keystrokes("tab x");
    let s = state.clone();
    rig.until_clocked("the plain Tab", move |cx| s.read_with(cx, |s, _| s.text().to_string().ends_with("    ")));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "items.iter().ifx    ");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_tab_switched_before_the_postfix_answer_leaves_both_editors_alone(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b""), ("b.rs", b"")]);
    let other = rig.project().join("b.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(other, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the first tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let second = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let second = second.read_with(&rig.cx, |v, _| v.state.clone());
    let file = rig.project().join("a.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the second tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    type_postfix_key(&mut rig, &state);
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    // simulate_keystrokes would drain the executor, letting a fast reply expand before the tab switch.
    rig.cx.update(|window, cx| {
        assert!(window.dispatch_keystroke(gpui_kit::Keystroke::parse("tab").unwrap(), cx));
        editors.update(cx, |e, cx| e.activate(0, cx));
    });
    rig.settle(Duration::from_millis(1200));
    assert_eq!(text(&rig, &state).0, "items.iter().if");
    assert_eq!(text(&rig, &second).0, "");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn the_completion_list_offers_templates_and_postfix_rows(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("p d");
    let s = state.clone();
    rig.until_clocked("the menu", move |cx| s.read_with(cx, |s, _| s.completion_menu_state().open));
    let labels: Vec<String> =
        state.read_with(&rig.cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect());
    assert_eq!(labels.first().map(String::as_str), Some("pd"), "{labels:?}");
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(text(&rig, &state), ("println!(\"{:?}\", );".into(), 17..17));

    rig.cx.simulate_keystrokes("enter v . m a");
    let s = state.clone();
    rig.until_clocked("the postfix menu", move |cx| {
        s.read_with(cx, |s, _| {
            s.completion_menu_state().open && s.completion_menu_state().items.iter().any(|i| i.label == "match")
        })
    });
    rig.cx.simulate_keystrokes("enter");
    let (t, _) = text(&rig, &state);
    assert!(t.ends_with("match v {\n    \n}") || t.contains("match v {"), "{t:?}");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn cmd_j_lists_templates_only(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("cmd-j");
    let s = state.clone();
    rig.until_clocked("the template list", move |cx| s.read_with(cx, |s, _| s.completion_menu_state().open));
    let labels: Vec<String> =
        state.read_with(&rig.cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect());
    assert!(labels.contains(&"fn".to_string()) && labels.contains(&"tmod".to_string()), "{labels:?}");
    rig.cx.simulate_keystrokes("t m o d");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    assert!(
        text(&rig, &state).0.starts_with("#[cfg(test)]\nmod tests {\n    use super::*;"),
        "{:?}",
        text(&rig, &state)
    );
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn surround_with_wraps_the_selection(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"foo();\nbar();")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a cmd-alt-t" } else { "ctrl-a cmd-alt-t" });
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("surround-menu-0").is_some(), "the popup is shown");
    rig.cx.simulate_keystrokes("down enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "if  {\n    foo();\n    bar();\n}");
    rig.cx.simulate_keystrokes(common::UNDO);
    assert_eq!(text(&rig, &state).0, "foo();\nbar();");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn user_templates_and_disabled_ones_come_from_the_config_files(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake_with(cx, &[("a.rs", b"")], |project| {
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("live-templates.json"),
            r#"{"templates":{"user.zz":{"id":"user.zz","group":"User","abbrev":"zz","description":"d","body":"hello $NAME$ $END$","contexts":["rust"]}},"deleted":["rust.loop"]}"#,
        )
        .unwrap();
        std::fs::write(config.join("postfix-templates.json"), r#"{"disabled":["rust.if"]}"#).unwrap();
    });
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("z z tab");
    assert_eq!(text(&rig, &state), ("hello  ".into(), 6..6));
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a backspace x . i f tab"
    } else {
        "ctrl-a backspace x . i f tab"
    });
    assert_eq!(text(&rig, &state).0, "x.if    ", "a disabled postfix template stays text, tab indents");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a backspace l o o p tab"
    } else {
        "ctrl-a backspace l o o p tab"
    });
    assert!(!text(&rig, &state).0.contains('{'), "a deleted template is gone: {:?}", text(&rig, &state));
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn postfix_on_a_wider_expression_asks_which_one(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn f() {\n    let c = a + b.par\n}")]);
    rig.trust();
    let state = open(&mut rig);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(1, 21), window, cx)
    });
    rig.cx.simulate_keystrokes("tab");
    rig.until_clocked("the Expressions chooser", |cx| cx.debug_bounds("surround-menu-1").is_some());
    rig.cx.simulate_keystrokes("down down enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "fn f() {\n    let c = (a + b)\n}");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn surround_without_selection_wraps_the_whole_statement(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn f() {\n    foo(\n        1,\n    );\n}")]);
    rig.trust();
    let state = open(&mut rig);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(1, 6), window, cx)
    });
    rig.cx.simulate_keystrokes("cmd-alt-t");
    rig.until_clocked("the popup", |cx| cx.debug_bounds("surround-menu-0").is_some());
    rig.cx.simulate_keystrokes("down enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "fn f() {\n    if  {\n        foo(\n            1,\n        );\n    }\n}");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn tab_with_the_list_open_takes_the_selected_template_row(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("p d");
    let s = state.clone();
    rig.until_clocked("the menu", move |cx| s.read_with(cx, |s, _| s.completion_menu_state().open));
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(text(&rig, &state), ("println!(\"{:?}\", );".into(), 17..17));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "p d".replace(' ', ""), "one undo step");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn typing_the_closing_quote_over_the_auto_closed_one_closes_the_list(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("\" d");
    let s = state.clone();
    rig.until_clocked("the menu", move |cx| s.read_with(cx, |s, _| s.completion_menu_state().open));
    assert_eq!(text(&rig, &state), ("\"d\"".into(), 2..2));
    rig.cx.simulate_keystrokes("\"");
    assert_eq!(text(&rig, &state), ("\"d\"".into(), 3..3), "the caret stepped over the quote");
    assert!(!state.read_with(&rig.cx, |s, _| s.completion_menu_state().open), "the list closed");
    rig.cx.simulate_keystrokes("tab");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
    assert!(text(&rig, &state).0.starts_with("\"d\""), "{:?}", text(&rig, &state));
    assert!(!text(&rig, &state).0.contains("20"), "no date template: {:?}", text(&rig, &state));
}

#[gpui_kit::test]
fn typing_a_closing_bracket_over_the_auto_closed_one_closes_the_list(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"")]);
    let state = open(&mut rig);
    rig.cx.simulate_keystrokes("( d");
    let s = state.clone();
    rig.until_clocked("the menu", move |cx| s.read_with(cx, |s, _| s.completion_menu_state().open));
    rig.cx.simulate_keystrokes(")");
    assert_eq!(text(&rig, &state), ("(d)".into(), 3..3));
    assert!(!state.read_with(&rig.cx, |s, _| s.completion_menu_state().open), "the list closed");
}

fn open_named(rig: &mut Rig, name: &str) -> Entity<EditorState> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    state
}

#[gpui_kit::test]
fn a_go_error_postfix_returns_what_the_function_returns(cx: &mut TestAppContext) {
    let source = "package a\n\nfunc f() (int, string, error) {\n\terr.rr\n}\n";
    let mut rig = rig_with(cx, &[("a.go", source.as_bytes())]);
    let state = open_named(&mut rig, "a.go");
    let caret = source.find(".rr").unwrap() + 3;
    state.update(&mut rig.cx, |s, cx| s.set_selected_range(caret..caret, cx));
    rig.cx.simulate_keystrokes("tab");
    let s = state.clone();
    rig.until_clocked("the expansion", move |cx| s.read_with(cx, |s, _| s.text() != source));
    let expected = "package a\n\nfunc f() (int, string, error) {\n\tif err != nil {\n\t\treturn 0, \"\", err\n\t}\n}\n";
    assert_eq!(text(&rig, &state).0, expected);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn surrounding_ruby_code_takes_the_text_of_its_heredoc_along(cx: &mut TestAppContext) {
    let source = "a\nx = <<~X\n  text\nX\n";
    let mut rig = rig_with(cx, &[("a.rb", source.as_bytes())]);
    let state = open_named(&mut rig, "a.rb");
    state.update(&mut rig.cx, |s, cx| s.set_selected_range(0..source.find("\n  text").unwrap(), cx));
    rig.cx.simulate_keystrokes("cmd-alt-t");
    rig.until_clocked("the popup", |cx| cx.debug_bounds("surround-menu-0").is_some());
    rig.cx.simulate_keystrokes("down enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "if \n  a\n  x = <<~X\n    text\n  X\nend\n");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}
