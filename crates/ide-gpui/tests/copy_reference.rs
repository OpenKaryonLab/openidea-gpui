//! Copy Reference (⌥⇧⌘C): the key path at the caret in YAML, `path:line` elsewhere.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Action as _, TestAppContext};
use ide_gpui::actions::CopyReference;

const WORKFLOW: &[u8] =
    b"on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n";

fn copied_at(rig: &mut Rig, file: &str, pos: ide_core::Pos) -> Option<String> {
    let path = rig.project().join(file);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let ws = rig.ws.clone();
    let name = file.rsplit('/').next().unwrap().to_owned();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).name() == name)));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.goto(pos, window, cx)));
    rig.cx.update(|window, cx| window.dispatch_action(CopyReference.boxed_clone(), cx));
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
}

#[gpui_kit::test]
fn yaml_copies_the_key_path_at_the_caret(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[(".github/workflows/ci.yml", WORKFLOW)]);
    let copied = copied_at(&mut rig, ".github/workflows/ci.yml", ide_core::Pos::new(5, 9));
    assert_eq!(copied.as_deref(), Some("jobs.build.steps[0].uses"));
}

#[gpui_kit::test]
fn other_files_copy_the_path_and_line(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("src/notes.txt", b"one\ntwo\nthree\n")]);
    let copied = copied_at(&mut rig, "src/notes.txt", ide_core::Pos::new(2, 1));
    assert_eq!(copied.as_deref(), Some("src/notes.txt:3"));
}

#[gpui_kit::test]
fn json_copies_the_key_path_and_the_pointer(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.json", b"{\n  \"a/b\": [1, {\"c\": 2}],\n  \"d\": {\"e\": 3}\n}\n")]);
    assert_eq!(copied_at(&mut rig, "a.json", ide_core::Pos::new(2, 9)).as_deref(), Some("d.e"));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.goto(ide_core::Pos::new(1, 15), window, cx)));
    rig.cx.update(|window, cx| window.dispatch_action(ide_gpui::actions::CopyJsonPointer.boxed_clone(), cx));
    rig.cx.run_until_parked();
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("/a~1b/1/c"));
}
