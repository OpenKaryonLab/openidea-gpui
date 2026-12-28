//! The Android preview opens beside the file it draws and says what it lacks.

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use ide_gpui::android::preview::{self, CancelAndroidPreview, ShowAndroidPreview, Stage};

const LAYOUT: &str = "app/src/main/res/layout/main.xml";

fn open(rig: &mut Rig, file: &str) {
    let file = rig.project().join(file);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the file", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(&file)))
    });
    let state = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
}

fn groups(rig: &Rig) -> usize {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).group_count())
}

#[gpui_kit::test]
fn a_layout_is_previewed_beside_its_file(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 2] = [(LAYOUT, b"<FrameLayout />"), ("A.kt", b"fun a() {}\n")];
    let mut rig = rig_with(cx, &files);
    rig.trust();
    open(&mut rig, "A.kt");
    rig.cx.dispatch_action(ShowAndroidPreview);
    assert_eq!(groups(&rig), 1, "a plain Kotlin file has no preview");

    open(&mut rig, LAYOUT);
    rig.cx.dispatch_action(ShowAndroidPreview);
    assert_eq!(groups(&rig), 2);
    let ws = rig.ws.clone();
    let shown = rig.ws.read_with(&rig.cx, preview::current).expect("the preview");
    let p = shown.clone();
    rig.until("the status", move |cx| p.read_with(cx, |p, _| p.stage() != Stage::Checking));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let stage = shown.read_with(&rig.cx, |p, _| p.stage());
    // Which of the two is missing first depends on the machine's JDKs.
    assert!(matches!(stage, Stage::NoJdk | Stage::NoEngine), "{stage:?}");
    assert!(rig.cx.debug_bounds("android-preview-card").is_some());
    assert!(rig.cx.debug_bounds("android-preview-engine").is_some() == (stage == Stage::NoEngine));
    let editor = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()));
    assert!(editor.is_some_and(|p| p.ends_with(LAYOUT)), "the file keeps the keyboard");

    // Shown again it is the same tab, and closing it takes its group away.
    rig.cx.dispatch_action(ShowAndroidPreview);
    rig.cx.dispatch_action(CancelAndroidPreview);
    assert_eq!(groups(&rig), 2);
    let key = preview::tab_key(&shown.read_with(&rig.cx, |p, _| p.path().to_owned()));
    rig.ws.update(&mut rig.cx, |w, cx| w.editors().clone().update(cx, |a, cx| a.close_extra(&key, cx)));
    assert_eq!(groups(&rig), 1);
}
