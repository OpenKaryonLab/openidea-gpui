//! A language server's `window/showDocument` (sourcekit-lsp's Expand Macro) opens the file with the range selected.

mod common;

use common::{rig_fake, rig_with};
use gpui_kit::{Focusable as _, TestAppContext};
use ide_core::{IdeEvent, Pos, Range};
use ide_gpui::backend::BackendEvent;

#[gpui_kit::test]
fn a_shown_document_opens_with_its_range_selected(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"// show: shown.fk\n"), ("shown.fk", b"first\n  value here\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the shown file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("shown.fk")))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let executor = rig.cx.executor();
    rig.until("the selection", |cx| {
        // The selection waits for the host to hold the text, retrying on a timer.
        executor.advance_clock(std::time::Duration::from_millis(100));
        state.read_with(cx, |s, _| !s.selected_range().is_empty())
    });
    let selected = state.read_with(&rig.cx, |s, _| s.text().slice(s.selected_range()).to_string());
    assert_eq!(selected, "value");
    assert!(!view.read_with(&rig.cx, |v, _| v.read_only), "a file of the project stays editable");
}

#[gpui_kit::test]
fn show_document_without_focus_keeps_the_active_tab_and_selects_the_utf16_range(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("edit.txt", b"keep typing"), ("shown.txt", "first\n🙂 value here\n".as_bytes())]);
    let ws = rig.ws.clone();
    let edit = rig.project().join("edit.txt");
    let shown = rig.project().join("shown.txt");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(edit, None, window, cx)));
    rig.until("the original tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let original = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let focus = original.read_with(&rig.cx, |v, cx| v.state.read(cx).focus_handle(cx));
    let events = ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    // The emoji occupies two UTF-16 code units.
    let event = IdeEvent::LspShowDocument {
        uri: String::new(),
        path: Some(shown.clone().into()),
        selection: Some(Range::new(Pos::new(1, 3), Pos::new(1, 8))),
        take_focus: false,
    };
    rig.cx.update(|window, cx| {
        window.focus(&focus, cx);
        events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event)));
    });
    let executor = rig.cx.executor();
    rig.until("the background selection", |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).tabs().iter().any(|tab| {
                let view = tab.read(cx);
                if view.path != shown {
                    return false;
                }
                let state = view.state.read(cx);
                let range = state.selected_range();
                if range.is_empty() {
                    return false;
                }
                assert_eq!(state.text().slice(range).to_string(), "value");
                true
            })
        })
    });
    rig.cx.run_until_parked();
    assert!(ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).as_ref() == Some(&original)));
    assert!(rig.cx.update(|window, _| focus.is_focused(window)));
}
