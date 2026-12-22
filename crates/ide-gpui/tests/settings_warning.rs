//! An invalid value in a `settings.toml` is named in a warning that opens the file.

mod common;
use common::*;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn an_invalid_project_setting_is_named_and_its_file_opens(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[(".openidea/settings.toml", b"[editor]\ntabSize = false\nfontSize = 17\n")]);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let warning = |cx: &mut gpui_kit::VisualTestContext| {
        overlay.read_with(cx, |o, _| {
            o.balloons().iter().find(|e| e.text.contains("settings.toml")).map(|e| (e.id, e.text.clone()))
        })
    };
    rig.until("the warning", |cx| warning(cx).is_some());
    let (id, text) = warning(&mut rig.cx).unwrap();
    assert!(text.starts_with("Invalid settings in .openidea/settings.toml\neditor.tabSize — "), "{text}");
    assert!(text.ends_with("\nUsing global settings or defaults for these values."), "{text}");
    assert!(!text.contains("fontSize"), "a valid value is not reported: {text}");
    let open = overlay.update(&mut rig.cx, |o, _| o.take_action(id, 0)).unwrap();
    rig.cx.update(|window, cx| open(window, cx));
    let ws = rig.ws.clone();
    rig.until("the settings file", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(".openidea/settings.toml"))
        })
    });
}
