//! Sync Requirements from Imports: the dialog proposes what the imports of the project need, an ambiguous import
//! blocks Apply until chosen, Cancel writes nothing, Apply appends, and a second scan has nothing left to propose.
//! Needs `python3` with `venv`; the interpreter's packages are hand-written dist-info folders, no network.

mod common;

use common::rig_prepared;
use gpui_kit::TestAppContext;
use ide_gpui::reqsync::SyncDialog;
use std::path::{Path, PathBuf};
use std::process::Command;

fn dist(site: &Path, folder: &str, name: &str, files: &[&str]) {
    let dir = site.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("METADATA"), format!("Metadata-Version: 2.1\nName: {name}\nVersion: 1\n")).unwrap();
    std::fs::write(dir.join("RECORD"), files.iter().map(|f| format!("{f},,\n")).collect::<String>()).unwrap();
    // Python 3.12 leaves the files of RECORD that are missing out of the distribution's file list.
    for file in files {
        let path = site.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
}

/// The project's `.venv` with a few distributions installed; `false` when there is no python3 to make it.
fn environment(project: &Path) -> bool {
    let venv = project.join(".venv");
    let made = Command::new("python3").args(["-I", "-m", "venv", "--without-pip"]).arg(&venv).status();
    if !made.is_ok_and(|s| s.success()) {
        return false;
    }
    let python = [venv.join("bin/python"), venv.join("Scripts/python.exe")].into_iter().find(|p| p.exists()).unwrap();
    let site = Command::new(python)
        .args(["-I", "-c", "import sysconfig; print(sysconfig.get_paths()['purelib'])"])
        .output()
        .unwrap();
    let site = PathBuf::from(String::from_utf8(site.stdout).unwrap().trim());
    dist(&site, "Requests-2.dist-info", "Requests", &["requests/__init__.py"]);
    dist(&site, "PyYAML-6.dist-info", "PyYAML", &["yaml/__init__.py"]);
    dist(&site, "google_x-1.dist-info", "google-x", &["google/protobuf/__init__.py", "google/x.py"]);
    dist(&site, "google_y-1.dist-info", "google-y", &["google/protobuf/__init__.py"]);
    true
}

fn open_dialog(rig: &mut common::Rig, path: &Path) -> gpui_kit::Entity<SyncDialog> {
    let path = path.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| ide_gpui::reqsync::start(w, Some(path), window, cx)));
    let ws = rig.ws.clone();
    rig.until("the dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<SyncDialog>().is_some()));
    rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<SyncDialog>()).unwrap()
}

#[gpui_kit::test]
fn sync_requirements_chooses_applies_cancels_and_finds_nothing_more(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("requirements.txt", b"# pins\nflask==2.0\n"),
        (
            "app.py",
            b"import os\nimport requests\nimport helper\nimport flask\nfrom google import protobuf\nimport yaml\n\
              from google.cloud import storage\n",
        ),
        ("helper.py", b"import json\n"),
    ];
    let mut ready = true;
    let mut rig = rig_prepared(cx, files, false, |project| ready = environment(project));
    if !ready {
        return common::skipped("python3 with venv is not installed");
    }
    rig.trust();
    let path = rig.project().join("requirements.txt");
    let original = "# pins\nflask==2.0\n";

    // Escape closes the dialog and writes nothing.
    let dialog = open_dialog(&mut rig, &path);
    let d = dialog.clone();
    rig.until_clocked("the proposal", |cx| d.read_with(cx, |d, _| d.plan().is_some()));
    let plan = dialog.read_with(&rig.cx, |d, _| d.plan().cloned().unwrap());
    let added: Vec<&str> = plan.additions.iter().map(|a| a.package.as_str()).collect();
    assert_eq!(added, ["PyYAML", "Requests"], "{plan:?}");
    assert_eq!(plan.picks.len(), 1);
    assert_eq!(plan.picks[0].import, "google.protobuf");
    assert_eq!(plan.unresolved, ["google.cloud.storage"]);
    rig.cx.simulate_keystrokes("escape");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<SyncDialog>().is_none()));
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    // The ambiguous import has to be chosen (or unticked) before Apply does anything.
    let dialog = open_dialog(&mut rig, &path);
    let d = dialog.clone();
    rig.until_clocked("the proposal", |cx| d.read_with(cx, |d, _| d.plan().is_some()));
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<SyncDialog>().is_some()), "Apply is not ready");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.choose(0, 1, cx)));
    rig.cx.simulate_keystrokes("enter");
    let file = path.clone();
    rig.until("the requirements written", |_| std::fs::read_to_string(&file).unwrap() != original);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{original}PyYAML\nRequests\ngoogle-y\n"));
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<SyncDialog>().is_none()));

    // A repeated scan proposes nothing.
    rig.cx.update(|window, cx| {
        let path = path.clone();
        rig.ws.update(cx, |w, cx| ide_gpui::reqsync::start(w, Some(path), window, cx))
    });
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until_clocked("the notice", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|n| n.text.starts_with("Nothing to add")))
    });
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<SyncDialog>().is_none()));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{original}PyYAML\nRequests\ngoogle-y\n"));
}

/// A scan that is still running when the dialog closes does not come back as a notice or a dialog.
#[gpui_kit::test]
fn a_late_answer_after_closing_does_nothing(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("requirements.txt", b"requests\n"), ("app.py", b"import requests\n")];
    let mut ready = true;
    let mut rig = rig_prepared(cx, files, false, |project| ready = environment(project));
    if !ready {
        return common::skipped("python3 with venv is not installed");
    }
    rig.trust();
    let path = rig.project().join("requirements.txt");
    open_dialog(&mut rig, &path);
    rig.cx.simulate_keystrokes("escape");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    for _ in 0..100 {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<SyncDialog>().is_none()));
    assert!(overlay.read_with(&rig.cx, |o, _| o.log().iter().all(|n| !n.text.starts_with("Nothing to add"))));
}

/// The text of an unsaved requirements buffer counts, and one Undo takes the applied names back.
#[gpui_kit::test]
fn an_unsaved_requirements_buffer_is_scanned_and_apply_can_be_undone(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] =
        &[("requirements.txt", b"flask\n"), ("app.py", b"import requests\nimport yaml\nimport flask\n")];
    let mut ready = true;
    let mut rig = rig_prepared(cx, files, false, |project| ready = environment(project));
    if !ready {
        return common::skipped("python3 with venv is not installed");
    }
    rig.trust();
    let path = rig.project().join("requirements.txt");
    let f = path.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f, None, window, cx)));
    let ws = rig.ws.clone();
    let want = path.clone();
    rig.until("the file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    let v = view.clone();
    rig.until("the text", |cx| v.read_with(cx, |v, cx| v.text(cx) == "flask\n"));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.replace_text(6..6, "PyYAML\n".into(), window, cx)));
    let before = view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert_eq!(before, "flask\nPyYAML\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "flask\n");

    let dialog = open_dialog(&mut rig, &path);
    let d = dialog.clone();
    rig.until_clocked("the proposal", |cx| d.read_with(cx, |d, _| d.plan().is_some()));
    let plan = dialog.read_with(&rig.cx, |d, _| d.plan().cloned().unwrap());
    let added: Vec<&str> = plan.additions.iter().map(|a| a.package.as_str()).collect();
    assert_eq!(added, ["Requests"], "the buffer already declares PyYAML: {plan:?}");
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.apply(cx)));
    let v = view.clone();
    rig.until("the names in the buffer", |cx| v.read_with(cx, |v, cx| v.text(cx).contains("Requests")));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), format!("{before}Requests\n"));
    // Undo goes to the host only once the editor has seen the host announce the edit.
    let v = view.clone();
    rig.until("the host to announce it", move |cx| v.read_with(cx, |v, _| v.refactoring()));
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes(common::UNDO);
    let v = view.clone();
    let want = before.clone();
    rig.until("the host's undo", move |cx| v.read_with(cx, |v, cx| v.text(cx) == want));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), before);
}

/// Space toggles the focused checkbox; Enter on a focused control does not apply; closing returns the focus.
#[gpui_kit::test]
fn the_keyboard_toggles_checkboxes_never_applies_from_a_control_and_focus_returns(cx: &mut TestAppContext) {
    use gpui_kit::{Focusable as _, KeyDownEvent, KeyUpEvent, Keystroke};
    let files: &[(&str, &[u8])] = &[("requirements.txt", b"flask\n"), ("app.py", b"import requests\nimport flask\n")];
    let mut ready = true;
    let mut rig = rig_prepared(cx, files, false, |project| ready = environment(project));
    if !ready {
        return common::skipped("python3 with venv is not installed");
    }
    rig.trust();
    let path = rig.project().join("requirements.txt");
    let f = path.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f, None, window, cx)));
    let ws = rig.ws.clone();
    let want = path.clone();
    rig.until("the file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let editor = view.read_with(&rig.cx, |v, cx| v.state.read(cx).focus_handle(cx));
    rig.cx.update(|window, cx| window.focus(&editor, cx));

    let key = |rig: &mut common::Rig, name: &'static str| {
        let keystroke = Keystroke::parse(name).unwrap();
        rig.cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        rig.cx.simulate_event(KeyUpEvent { keystroke });
    };
    let dialog = open_dialog(&mut rig, &path);
    let d = dialog.clone();
    rig.until_clocked("the proposal", |cx| d.read_with(cx, |d, _| d.plan().is_some()));
    let ticked = |rig: &mut common::Rig| dialog.read_with(&rig.cx, |d, _| d.plan().unwrap().additions[0].on);
    assert!(ticked(&mut rig));
    rig.cx.update(|window, cx| window.focus_next(cx));

    key(&mut rig, "space");
    assert!(!ticked(&mut rig), "Space unticks the focused checkbox");
    key(&mut rig, "space");
    assert!(ticked(&mut rig));

    key(&mut rig, "enter");
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<SyncDialog>().is_some()), "Enter on a control applied");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "flask\n");

    rig.cx.simulate_keystrokes("escape");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<SyncDialog>().is_none()));
    assert!(rig.cx.update(|window, _| editor.is_focused(window)), "the focus went back to the editor");
}
