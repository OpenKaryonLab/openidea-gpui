//! PHP in the editor.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn alt_enter_on_a_string_replaces_its_quotes(cx: &mut TestAppContext) {
    let source = "<?php\n$a = 'say \"hi\"';\n";
    let mut rig = rig_with(cx, &[("a.php", source.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.php");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let caret = source.find("hi").unwrap() + 1;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("alt-enter");
    let titles = |s: &gpui_kit::component::input::EditorState| -> Vec<String> {
        s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect()
    };
    let s = state.clone();
    rig.until("the intention", |cx| s.read_with(cx, |s, _| titles(s).iter().any(|t| t == "Replace quotes")));
    for _ in 0..state.read_with(&rig.cx, |s, _| titles(s).iter().position(|t| t == "Replace quotes")).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let (text, cursor) = state.read_with(&rig.cx, |s, _| (s.text().to_string(), s.cursor()));
    assert_eq!(text, "<?php\n$a = \"say \\\"hi\\\"\";\n");
    assert_eq!(&text[cursor..=cursor], "i", "the caret stays in front of the same character");
}
