//! File › Override File Type…: the list, the language of the open file, and the way back.
mod common;

use gpui_kit::TestAppContext;
use ide_gpui::filetypes::OverrideFileType;

#[gpui_kit::test]
fn the_picked_type_applies_to_the_open_file_and_can_be_reverted(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("notes.txt", b"# a\n")]);
    let file = rig.project().join("notes.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(view.read_with(&rig.cx, |v, _| v.language.clone()), "plaintext");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    let pick = |rig: &mut common::Rig, typed: &str| {
        rig.cx.update(|window, cx| window.dispatch_action(Box::new(OverrideFileType), cx));
        rig.cx.run_until_parked();
        assert!(chooser.read_with(&rig.cx, |c, _| c.is_open()));
        rig.cx.update(|window, cx| {
            chooser.update(cx, |c, cx| {
                c.set_query(typed, window, cx);
                assert_eq!(c.selected_label(), Some(typed));
                c.pick(window, cx)
            })
        });
    };
    pick(&mut rig, "Markdown");
    rig.until("Markdown", |cx| view.read_with(cx, |v, _| v.language == "markdown"));
    let text = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap();
    assert!(text.contains("notes.txt") && text.contains("markdown"), "{text}");
    pick(&mut rig, "Revert File Type Override");
    rig.until("the detected type", |cx| view.read_with(cx, |v, _| v.language == "plaintext"));
}
