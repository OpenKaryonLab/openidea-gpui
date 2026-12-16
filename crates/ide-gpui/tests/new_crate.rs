//! New Cargo Crate from the project tree's New menu: a library under `crates/*` shows in the Cargo window without a
//! `members` entry, Escape writes nothing, and a name that is taken disables Create.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::newcrate::NewCrateDialog;
use ide_gpui::workspace::ToolId;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const FILES: &[(&str, &[u8])] = &[
    ("Cargo.toml", b"[workspace]\nmembers = [\"crates/*\"]\nresolver = \"2\"\n"),
    ("crates/a/Cargo.toml", b"[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    ("crates/a/src/lib.rs", b""),
];

fn rig_new(cx: &mut TestAppContext) -> Rig {
    let mut rig = rig_with(cx, FILES);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    rig
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.insert(path.clone(), Vec::new());
                pending.push(path);
            } else {
                files.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// Opens New › Cargo Crate on the project folder and waits for the first plan.
fn open_dialog(rig: &mut Rig) -> Entity<NewCrateDialog> {
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.until("the tree", |cx| cx.debug_bounds("tree-root").is_some());
    let root = rig.cx.debug_bounds("tree-root").expect("the project root row").center();
    rig.cx.simulate_click(root, Modifiers::none());
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| {
        let handle = gpui_kit::Focusable::focus_handle(tree.read(cx), cx);
        window.focus(&handle, cx)
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("ctrl-enter");
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let menu = rig.cx.debug_bounds("tree-new-0").is_some();
    let at =
        rig.cx.debug_bounds("tree-new-102").unwrap_or_else(|| panic!("no Cargo Crate row; menu open: {menu}")).center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.new_crate_dialog().cloned()).expect("the dialog");
    let d = dialog.clone();
    rig.until("the first plan", move |cx| d.read_with(cx, |d, _| d.plan.is_some()));
    dialog
}

fn type_into(rig: &mut Rig, dialog: &Entity<NewCrateDialog>, location: bool, text: &str) {
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            let field = if location { &d.location } else { &d.name };
            field.update(cx, |s, cx| s.focus(window, cx))
        })
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    rig.cx.simulate_input(text);
    let d = dialog.clone();
    rig.until("the plan", move |cx| d.read_with(cx, |d, _| d.ready()));
}

fn type_name(rig: &mut Rig, dialog: &Entity<NewCrateDialog>, name: &str) {
    type_into(rig, dialog, false, name);
}

fn focus_name(rig: &mut Rig, dialog: &Entity<NewCrateDialog>) {
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.name.update(cx, |s, cx| s.focus(window, cx))));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_library_made_from_the_new_menu_appears_in_the_cargo_window(cx: &mut TestAppContext) {
    let mut rig = rig_new(cx);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the first package", |cx| cx.debug_bounds("cargo-package-a").is_some());
    let project = dunce::canonicalize(rig.project()).unwrap();
    let manifest = std::fs::read(project.join("Cargo.toml")).unwrap();

    let dialog = open_dialog(&mut rig);
    let location = dialog.read_with(&rig.cx, |d, cx| d.location.read(cx).value().to_string());
    assert_eq!(Path::new(&location), project.join("crates"), "the folder of the `crates/*` member glob");
    type_name(&mut rig, &dialog, "b");
    let plan = dialog.read_with(&rig.cx, |d, _| d.plan.clone().unwrap());
    assert_eq!(plan.rejection, None);
    assert_eq!(plan.covered_by.as_deref(), Some("crates/*"));
    assert!(plan.manifest_preview.is_empty(), "the manifest stays as it is");
    assert!(rig.cx.debug_bounds("newcrate-preview").is_some());

    focus_name(&mut rig, &dialog);
    rig.cx.simulate_keystrokes("enter");
    let entry = project.join("crates/b/src/lib.rs");
    rig.until("the new crate", |_| entry.is_file());
    rig.until("the package in the Cargo window", |cx| cx.debug_bounds("cargo-package-b").is_some());
    assert_eq!(std::fs::read(project.join("Cargo.toml")).unwrap(), manifest, "`crates/*` already lists it");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.new_crate_dialog().is_none()), "the dialog closed");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.until("the crate selected in the tree", |cx| {
        tree.read_with(cx, |t, _| t.selection() == [project.join("crates/b")])
    });
    let ws = rig.ws.clone();
    rig.until("its lib.rs open", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().iter().any(|t| t.read(cx).path == entry))
    });
}

#[gpui_kit::test]
fn escape_writes_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_new(cx);
    let before = snapshot(&rig.project());
    let dialog = open_dialog(&mut rig);
    type_name(&mut rig, &dialog, "c");
    assert!(dialog.read_with(&rig.cx, |d, _| d.can_create()));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.new_crate_dialog().is_none()), "the dialog closed");
    assert_eq!(snapshot(&rig.project()), before, "every file and folder is as it was");
}

#[gpui_kit::test]
fn a_taken_name_disables_create_and_shows_why_by_the_field(cx: &mut TestAppContext) {
    let mut rig = rig_new(cx);
    let before = snapshot(&rig.project());
    let dialog = open_dialog(&mut rig);
    type_name(&mut rig, &dialog, "a");
    let (can, plan) = dialog.read_with(&rig.cx, |d, _| (d.can_create(), d.plan.clone().unwrap()));
    assert!(!can, "crates/a exists");
    assert!(plan.rejection.unwrap().message.contains("already exists"));
    assert!(rig.cx.debug_bounds("newcrate-location-error").is_some());
    focus_name(&mut rig, &dialog);
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(snapshot(&rig.project()), before, "Enter does not create over an existing crate");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.new_crate_dialog().is_some()), "the dialog stays");

    let tools = rig.project().join("tools").display().to_string();
    type_into(&mut rig, &dialog, true, &tools);
    type_name(&mut rig, &dialog, "a");
    let rejection = dialog.read_with(&rig.cx, |d, _| d.plan.clone().unwrap().rejection.unwrap());
    assert_eq!(rejection.field, ide_sdk::cargo_crate::CrateField::Name);
    assert!(rejection.message.contains("package named a"), "{}", rejection.message);
    assert!(rig.cx.debug_bounds("newcrate-name-error").is_some());
    assert!(!dialog.read_with(&rig.cx, |d, _| d.can_create()));
}

#[gpui_kit::test]
fn cancel_closes_the_dialog_and_the_action_works_again(cx: &mut TestAppContext) {
    let mut rig = rig_new(cx);
    let before = snapshot(&rig.project());
    let dialog = open_dialog(&mut rig);
    type_name(&mut rig, &dialog, "c");
    let at = rig.cx.debug_bounds("newcrate-cancel").expect("the Cancel button").center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.new_crate_dialog().is_none()), "Cancel closed it");
    assert_eq!(snapshot(&rig.project()), before);
    let again = open_dialog(&mut rig);
    assert_ne!(again, dialog, "a new dialog opened");
}

#[gpui_kit::test]
fn library_or_binary_is_chosen_from_the_keyboard(cx: &mut TestAppContext) {
    use ide_sdk::cargo_crate::CrateKind;
    let mut rig = rig_new(cx);
    let dialog = open_dialog(&mut rig);
    focus_name(&mut rig, &dialog);
    // Tab reaches the group at its checked radio; an arrow moves and checks.
    rig.cx.update(|window, cx| window.focus_next(cx));
    rig.cx.simulate_keystrokes("right");
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.kind), CrateKind::Binary);
    type_name(&mut rig, &dialog, "tool");
    let plan = dialog.read_with(&rig.cx, |d, _| d.plan.clone().unwrap());
    assert!(plan.files[1].ends_with("src/main.rs"), "{:?}", plan.files);
}
