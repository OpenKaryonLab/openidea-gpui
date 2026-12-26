//! SDKs and archives under External Libraries in the Project view.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use std::io::Write;
use std::path::Path;

fn jar(path: &Path, entry: &str, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    zip.start_file(entry, zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(text.as_bytes()).unwrap();
    zip.finish().unwrap();
}

/// Presses the row at `index` `count` times.
fn press(rig: &mut Rig, index: usize, count: usize) {
    rig.cx.run_until_parked();
    let row: &'static str = Box::leak(format!("tree-row-{index}").into_boxed_str());
    let position = rig.cx.debug_bounds(row).unwrap_or_else(|| panic!("{row} is not shown")).center();
    for click_count in 1..=count {
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        rig.cx.simulate_event(MouseDownEvent { position, modifiers, button, click_count, first_mouse: false });
        rig.cx.simulate_event(MouseUpEvent { position, modifiers, button, click_count });
    }
    rig.cx.run_until_parked();
}

fn names(rig: &Rig) -> Vec<String> {
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.read_with(&rig.cx, |t, _| t.visible())
}

fn wait_for(rig: &mut Rig, name: &'static str) {
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.until(name, |cx| tree.read_with(cx, |t, _| t.visible().iter().any(|n| n == name)));
}

/// Clicks the row `name`, the last one with that name, as a user opens it.
fn click(rig: &mut Rig, name: &'static str) {
    wait_for(rig, name);
    let at = names(rig).iter().rposition(|n| n == name).unwrap() + 1;
    press(rig, at, 1);
}

/// The rows below External Libraries, which follow the project's.
fn open_libraries(rig: &mut Rig) {
    let at = names(rig).len();
    press(rig, at, 1);
}

#[gpui_kit::test]
fn a_dependency_jar_opens_in_place_and_its_entries_are_read_only(cx: &mut TestAppContext) {
    let gradle = tempfile::tempdir().unwrap();
    let files = gradle.path().join("caches/modules-2/files-2.1/org.demo/lib/1.0/ab");
    jar(&files.join("lib-1.0.jar"), "notes.txt", "from the jar");
    let build = b"dependencies { implementation 'org.demo:lib:1.0' }\n";
    let mut rig = rig_with(cx, &[("build.gradle", build)]);
    let gradle_home = Some(gradle.path().to_path_buf());
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.update(&mut rig.cx, |t, _| t.set_caches(ide_gpui::modules::Caches { gradle_home, ..Default::default() }));
    wait_for(&mut rig, "build.gradle");
    open_libraries(&mut rig);
    rig.cx.run_until_parked();
    assert!(!names(&rig).iter().any(|n| n == "lib-1.0.jar"), "the build is not read before the project is trusted");
    rig.trust();
    click(&mut rig, "lib-1.0.jar");
    wait_for(&mut rig, "notes.txt");
    let at = names(&rig).iter().position(|n| n == "notes.txt").unwrap() + 1;
    press(&mut rig, at, 2);
    let ws = rig.ws.clone();
    rig.until("the entry", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    view.read_with(&rig.cx, |v, cx| assert_eq!((v.text(cx).as_str(), v.read_only), ("from the jar", true)));
}

#[gpui_kit::test]
fn a_trusted_project_lists_its_sdk_groups_with_their_folders(cx: &mut TestAppContext) {
    let classpath = br#"<classpath><classpathentry kind="lib" path="libs"/></classpath>"#;
    let mut rig = rig_with(cx, &[(".classpath", classpath), ("libs/inside.txt", b"")]);
    wait_for(&mut rig, "libs");
    let group: &'static str = {
        let name = rig.project().file_name().unwrap().to_string_lossy().into_owned();
        Box::leak(format!(".classpath ({name})").into_boxed_str())
    };
    open_libraries(&mut rig);
    rig.cx.run_until_parked();
    assert!(!names(&rig).iter().any(|n| n == group), "no tool runs in a project that is not trusted");
    rig.trust();
    click(&mut rig, group);
    click(&mut rig, "libs");
    wait_for(&mut rig, "inside.txt");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.new_from_template(0, 0, window, cx)));
    rig.cx.run_until_parked();
    assert!(tree.read_with(&rig.cx, |t, _| t.inline_input()).is_none(), "nothing is created in a library");
}
