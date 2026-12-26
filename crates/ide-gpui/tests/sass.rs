//! Sass members of other files in an open stylesheet: Go to Declaration and completion. No language server is needed.

mod common;

use gpui_kit::TestAppContext;

const TOKENS: &str = "$gap: 4px;\n@mixin card($pad) { padding: $pad; }\n";
const MAIN: &str = "@use 'tokens' as t;\n.a { @include t.card(1px); margin: t.$gap; }\n.b { margin: t.$ }\n";

#[gpui_kit::test]
fn members_of_a_used_file_complete_and_open(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("src/_tokens.scss", TOKENS.as_bytes()), ("src/main.scss", MAIN.as_bytes())]);
    rig.trust();
    let file = rig.project().join("src/main.scss");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());

    let at = MAIN.rfind("t.$").unwrap() + 3;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx);
    });
    rig.cx.simulate_input("g");
    let s = state.clone();
    rig.until_clocked("the variable", move |cx| {
        s.read_with(cx, |s, _| s.completion_menu_state().items.iter().any(|i| i.label == "$gap"))
    });
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let text = state.read_with(&rig.cx, |s, _| s.text().to_string());
    assert!(text.ends_with(".b { margin: t.$gap }\n"), "{text}");

    let at = MAIN.find("card").unwrap() + 1;
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(at..at, cx));
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    let (ws, tokens) = (rig.ws.clone(), rig.project().join("src/_tokens.scss"));
    rig.until_clocked("the mixin", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                let s = v.state.read(cx);
                v.path == tokens && ide_gpui::lsp::pos_at(s.text(), s.cursor()).line == 1
            })
        })
    });
}
