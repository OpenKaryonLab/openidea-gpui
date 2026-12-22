//! The menus list every area, and an item is available only while its action can run.

mod common;

use common::rig;
use gpui_kit::{MenuItem, TestAppContext};
use ide_gpui::menus::{GitInit, GitPush, RunSelected, StopSelected, menus};

fn available(rig: &mut common::Rig, action: &dyn gpui_kit::Action) -> bool {
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.is_action_available(action, cx))
}

#[test]
fn every_area_has_a_menu() {
    let menus = menus();
    let names: Vec<_> = menus.iter().map(|m| m.name.to_string()).collect();
    let mut expected = vec!["OpenIDEA GPUI", "File", "Edit", "View", "Navigate", "Code", "Run", "Git", "Tools", "Help"];
    // Window tabs are native to macOS only.
    if cfg!(target_os = "macos") {
        expected.push("Window");
    }
    assert_eq!(names, expected);
    let items = |name: &str| -> Vec<String> {
        let menu = menus.iter().find(|m| m.name == name).unwrap();
        menu.items
            .iter()
            .filter_map(|i| if let MenuItem::Action { name, .. } = i { Some(name.to_string()) } else { None })
            .collect()
    };
    assert!(
        ["Undo", "Redo", "Cut", "Copy", "Paste", "Select All"].iter().all(|n| items("Edit").contains(&n.to_string()))
    );
    let view = items("View");
    assert_eq!(view.len(), 49);
    for name in [
        "Project",
        "Problems",
        "Agent",
        "IRB Console",
        "Rust Console",
        "Restart Rust Console",
        "Logcat",
        "npm Scripts",
        "LSP Console",
        "Inspect Semantic Token",
        "Terminal",
        "Detach Terminal",
        "Dock Terminal",
        "Run",
        "Debug",
    ] {
        assert_eq!(view.iter().filter(|n| *n == name).count(), 1, "{name}");
    }
    assert!(items("Navigate").iter().any(|n| n.starts_with("Go to Definition")));
    assert!(items("Code").iter().any(|n| n.starts_with("Rename")));
    for name in ["Extract Interface", "Extract Superclass"] {
        assert!(items("Code").iter().any(|n| n.starts_with(name)), "{name}");
    }
    let ids: Vec<_> = ide_gpui::keymap::keymap_actions().iter().map(|a| a.id).collect();
    assert!(ids.contains(&"refactor.extractInterface") && ids.contains(&"refactor.extractSuperclass"), "{ids:?}");
}

#[gpui_kit::test]
fn actions_that_cannot_run_are_not_available(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    assert!(!available(&mut rig, &RunSelected), "restricted project, no configuration");
    assert!(!available(&mut rig, &StopSelected));
    assert!(!available(&mut rig, &GitPush), "not a repository");
    assert!(available(&mut rig, &GitInit));

    rig.trust();
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let config = ide_run::RunConfig {
        id: "t".into(),
        name: "t".into(),
        kind: "shell".into(),
        command: "sh".into(),
        args: vec!["-c".into(), "sleep 30".into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config, cx)));
    let r = run.clone();
    rig.until("the configuration", |cx| r.read_with(cx, |r, _| r.selected_config().is_some()));
    // The menu state follows the configuration once the window has been painted again.
    rig.until("Run", |cx| cx.update(|window, cx| window.is_action_available(&RunSelected, cx)));
    assert!(!available(&mut rig, &StopSelected));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.run_selected(cx)));
    assert!(available(&mut rig, &StopSelected));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.close_tab(0, cx)));
}

#[gpui_kit::test]
fn edit_items_act_on_the_active_editor_while_a_tool_window_has_the_focus(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    use gpui_kit::component::input::Undo;
    let mut rig = common::rig_with(cx, &[("a.txt", b"one\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.simulate_input("X");
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "Xone\n");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| {
        let handle = tree.read(cx).focus_handle(cx);
        window.focus(&handle, cx)
    });
    rig.cx.run_until_parked();
    assert!(available(&mut rig, &Undo), "the editor is not focused, the item still works");
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(Undo), cx));
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "one\n");
}

#[gpui_kit::test]
fn paste_with_the_focus_in_the_tree_leaves_the_document(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    use gpui_kit::component::input::Paste;
    let mut rig = common::rig_with(cx, &[("a.txt", b"one\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("PASTED".into()));
        let handle = tree.read(cx).focus_handle(cx);
        window.focus(&handle, cx)
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(Paste), cx));
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "one\n");
}

#[gpui_kit::test]
fn view_compact_mode_shrinks_the_tool_window_header_live(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let header_bottom = |rig: &mut common::Rig| {
        let island = rig.cx.debug_bounds("island-Project").expect("the Project window");
        let button = rig.cx.debug_bounds("tree-options-button").expect("a header button");
        (button.center().y - island.top()) * 2.
    };
    let before = header_bottom(&mut rig);
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::ToggleCompactMode), cx));
    rig.cx.run_until_parked();
    assert!(ide_gpui::theme::compact());
    let checked = || {
        menus()
            .iter()
            .find(|m| m.name == "View")
            .unwrap()
            .items
            .iter()
            .any(|i| matches!(i, MenuItem::Action { name, checked: true, .. } if name == "Compact Mode"))
    };
    assert!(checked(), "the menu item is checked");
    rig.until("the stored setting", |cx| {
        cx.update(|_, cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| a.compact_mode))
    });
    assert!(header_bottom(&mut rig) < before, "the header got lower");
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::ToggleCompactMode), cx));
    assert!(!ide_gpui::theme::compact());
    assert!(!checked(), "the check mark follows");
    rig.until("the stored setting", |cx| {
        cx.update(|_, cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| !a.compact_mode))
    });
}
