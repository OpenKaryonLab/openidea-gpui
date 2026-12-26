//! The context actions of `ide_language`'s registry, from Alt+Enter to the changed text.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};

/// `marked` (the caret at `|`) in an editor on `name`.
fn open(cx: &mut TestAppContext, name: &str, marked: &str) -> (Rig, Entity<EditorState>) {
    let caret = marked.find('|').expect("a caret");
    let mut rig = rig_with(cx, &[(name, marked.replacen('|', "", 1).as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    (rig, state)
}

/// Alt+Enter, then the action called `title`.
fn run(rig: &mut Rig, state: &Entity<EditorState>, title: &str) {
    let at = |s: &EditorState| s.code_action_menu_state().items.iter().position(|i| i.action.title == title);
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until(title, |cx| state.read_with(cx, |s, _| at(s).is_some()));
    for _ in 0..state.read_with(&rig.cx, |s, _| at(s)).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

fn text(rig: &Rig, state: &Entity<EditorState>) -> String {
    state.read_with(&rig.cx, |s, _| s.text().to_string())
}

#[gpui_kit::test]
fn alt_enter_sorts_the_properties_of_a_json_object(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.json", "{\n  \"b\": 1,\n  |\"a\": 2\n}\n");
    run(&mut rig, &state, "Sort properties alphabetically");
    assert_eq!(text(&rig, &state), "{\n  \"a\": 2,\n  \"b\": 1\n}\n");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.cursor()), 4, "the caret goes with its property");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
    assert_eq!(text(&rig, &state), "{\n  \"b\": 1,\n  \"a\": 2\n}\n");
}

#[gpui_kit::test]
fn alt_enter_on_a_number_writes_it_in_another_base(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.ts", "f(|255);\n");
    run(&mut rig, &state, "Convert to hex");
    assert_eq!(text(&rig, &state), "f(0xff);\n");
}

#[gpui_kit::test]
fn alt_enter_on_a_colour_converts_it(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.scss", "a { color: |#f00; }\n");
    run(&mut rig, &state, "Convert color to rgb()");
    assert_eq!(text(&rig, &state), "a { color: rgb(255, 0, 0); }\n");
}

/// Generate offers the table of contents, Alt+Enter does not.
#[gpui_kit::test]
fn generate_in_markdown_writes_a_table_of_contents(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.md", "# One\n|\n## Two\n");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-n" } else { "alt-insert" });
    let listed = |s: &EditorState| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect();
    rig.until_clocked("the entry", |cx| {
        state.read_with(cx, |s, _| -> Vec<String> { listed(s) }) == ["Table of Contents"]
    });
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), "# One\n<!-- TOC -->\n* [One](#one)\n  * [Two](#two)\n<!-- TOC -->\n## Two\n");
}

/// Check RegExp tries the literal on a sample, and closing it writes the edited expression as one undo step.
#[gpui_kit::test]
fn check_regexp_tries_a_literal_and_writes_the_edit_back(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.js", "x = /a|b/g.test(y);\n");
    let source = "x = /ab/g.test(y);\n";
    assert_eq!(text(&rig, &state), source);
    let shown = state.clone();
    let check = rig.cx.update(|window, cx| ide_gpui::checkregexp::open(&shown, "javascript", 5, window, cx)).unwrap();
    rig.cx.run_until_parked();
    rig.cx.simulate_input("xaby");
    let result = |rig: &Rig| check.read_with(&rig.cx, |c, _| c.result.clone());
    rig.cx.run_until_parked();
    let part = ide_gpui::checkregexp::Check::Match { text: "ab".into(), whole: false };
    assert_eq!(result(&rig), Some(part));
    let field = check.read_with(&rig.cx, |c, _| c.source.clone());
    field.update_in(&mut rig.cx, |f, window, cx| f.focus(window, cx));
    rig.cx.simulate_keystrokes("end");
    rig.cx.simulate_input("+/");
    rig.cx.run_until_parked();
    assert_eq!(result(&rig), Some(ide_gpui::checkregexp::Check::NoMatch));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), "x = /ab+\\//g.test(y);\n");
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
    assert_eq!(text(&rig, &state), source);
}

#[gpui_kit::test]
fn alt_enter_on_a_regular_expression_offers_the_check(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.ts", "x = /a|b/g;\n");
    run(&mut rig, &state, "Check RegExp");
    assert_eq!(text(&rig, &state), "x = /ab/g;\n");
    rig.cx.simulate_input("ab");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), "x = /ab/g;\n", "the dialog has the focus");
}
