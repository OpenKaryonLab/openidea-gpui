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

#[gpui_kit::test]
fn undo_and_redo_of_grouped_deletes_at_the_end_of_a_file_record_cleanly(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"say hello\nsay hello")]);
    open(&mut rig, "a.txt");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = |rig: &Rig| state.read_with(&rig.cx, |s, _| s.text().to_string());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(19..19, cx);
    });

    rig.cx.dispatch_action(StartRecordingMacro);
    rig.cx.run_until_parked();
    // Undo and Redo each put the three deletes back in one update, so their edits arrive together.
    let redo = if cfg!(target_os = "macos") { "cmd-shift-z" } else { "ctrl-y" };
    rig.cx.simulate_keystrokes(&format!("backspace backspace backspace {} {redo}", common::UNDO));
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(StopRecordingMacro);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "say hello\nsay he");

    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(9..9, cx));
    rig.cx.dispatch_action(PlayLastMacro);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "say he\nsay he");
}

#[gpui_kit::test]
fn edits_away_from_the_caret_are_not_replayed_at_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"use a;\nfn f() {\n    one\n    two\n}\n")]);
    open(&mut rig, "a.rs");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = |rig: &Rig| state.read_with(&rig.cx, |s, _| s.text().to_string());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(23..23, cx);
    });

    rig.cx.dispatch_action(StartRecordingMacro);
    rig.cx.run_until_parked();
    rig.cx.simulate_input("x");
    // A completion's auto-import arrives later, at the top; the caret stays where it was.
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.replace_text_in_ranges(&[(0..0, "use b;\n".into())], window, cx);
        s.set_selected_range(31..31, cx);
    });
    rig.cx.run_until_parked();
    // A second caret on the next line types along with this one.
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.replace_text_in_ranges(&[(31..31, "y".into()), (39..39, "y".into())], window, cx);
        s.set_selected_range(32..32, cx);
    });
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(StopRecordingMacro);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "use b;\nuse a;\nfn f() {\n    onexy\n    twoy\n}\n");

    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(41..41, cx));
    rig.cx.dispatch_action(PlayLastMacro);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "use b;\nuse a;\nfn f() {\n    onexy\n    twoyxy\n}\n");
}

#[gpui_kit::test]
fn a_paste_without_a_key_after_an_arrow_is_recorded(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n")]);
    open(&mut rig, "a.txt");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = |rig: &Rig| state.read_with(&rig.cx, |s, _| s.text().to_string());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(3..3, cx);
    });

    rig.cx.dispatch_action(StartRecordingMacro);
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("left");
    rig.cx.run_until_parked();
    // A paste from the context menu or the middle button comes without a key.
    rig.cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("!".into()));
    rig.cx.dispatch_action(gpui_kit::base::input::Paste);
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(StopRecordingMacro);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "on!e\ntwo\n");

    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(8..8, cx));
    rig.cx.dispatch_action(PlayLastMacro);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "on!e\ntw!o\n");
}
