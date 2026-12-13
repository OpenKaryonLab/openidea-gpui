//! Editor macros replay what the keys did, not only the text they inserted.

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use ide_gpui::recorder::{PlayLastMacro, StartRecordingMacro, StopRecordingMacro};

fn open(rig: &mut Rig, name: &str) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_macro_replays_auto_closed_brackets_and_accepted_completions(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn main() {\n    \n}\n")]);
    open(&mut rig, "a.rs");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = |rig: &Rig| state.read_with(&rig.cx, |s, _| s.text().to_string());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(16..16, cx);
    });

    rig.cx.dispatch_action(StartRecordingMacro);
    rig.cx.run_until_parked();
    // `(` inserts `()`, `)` only steps over the closer.
    rig.cx.simulate_input("f(x);pri");
    state.update_in(&mut rig.cx, |s, window, cx| {
        let item = lsp_types::CompletionItem { label: "println".into(), ..Default::default() };
        let caret = s.cursor();
        s.insert_completion(&item, caret - 3..caret, window, cx);
    });
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(StopRecordingMacro);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "fn main() {\n    f(x);println\n}\n");

    rig.cx.dispatch_action(PlayLastMacro);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "fn main() {\n    f(x);printlnf(x);println\n}\n");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.cursor()), 16 + 24);
}
