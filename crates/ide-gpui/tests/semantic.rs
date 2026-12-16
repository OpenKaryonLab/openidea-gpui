//! Semantic colours keep their place while the text is edited.

mod common;

use common::rig_fake;
use gpui_kit::TestAppContext;
use gpui_kit::component::input::Position;

#[gpui_kit::test]
fn semantic_colours_move_with_the_keys(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let x = 1;\nlet y = 2;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let columns = |rig: &common::Rig| -> Vec<(u32, u32, u32)> {
        state.read_with(&rig.cx, |s, _| {
            s.lsp()
                .semantic_tokens_cache()
                .iter()
                .map(|(r, _)| (r.start.line, r.start.character, r.end.character))
                .collect()
        })
    };
    let s = state.clone();
    rig.until_clocked("the tokens", move |cx| s.read_with(cx, |s, _| s.lsp().semantic_tokens_cache().len() == 2));
    assert_eq!(columns(&rig), vec![(0, 0, 3), (1, 0, 3)]);

    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(0, 0), window, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("z z");
    assert_eq!(columns(&rig), vec![(0, 2, 5), (1, 0, 3)]);
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(columns(&rig), vec![(1, 0, 3), (2, 0, 3)]);
}
