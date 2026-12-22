//! Tools › External Tools: a tool of the settings runs from the Tools menu's chooser in a Run tab, with the
//! macros of the active file and the project put into its arguments and working directory.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn an_external_tool_runs_with_the_macros_of_the_active_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("src/notes.txt", b"one\ntwo\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    // Prints its arguments and working directory. Windows' sh (MSYS) would print the directory as `/c/…`.
    let (program, arguments) = if cfg!(windows) {
        (
            "python3",
            "-c \"import os, sys; print('|'.join(sys.argv[1:] + [os.getcwd()]))\" $FileName$ $FileRelativePath$ $LineNumber$",
        )
    } else {
        ("sh", "-c 'echo \"$1|$2|$3|$(pwd)\"' tool $FileName$ $FileRelativePath$ $LineNumber$")
    };
    let tools = serde_json::json!([{
        "name": "Show",
        "program": program,
        "arguments": arguments,
        "workingDirectory": "$FileDir$",
    }]);
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "externalTools".into(),
        tools.to_string(),
    )
    .unwrap();
    let file = dunce::canonicalize(rig.project()).unwrap().join("src").join("notes.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));

    let tool = backend.effective().external_tools[0].clone();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.run_external_tool(&tool, cx)));
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let relative = std::path::Path::new("src").join("notes.txt");
    let expected = format!("notes.txt|{}|1|{}", relative.display(), file.parent().unwrap().display());
    rig.until("the tool's output", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains(&expected)))
    });
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.tool_shown(ide_gpui::workspace::ToolId::Run)), "it opens its console");
}

#[gpui_kit::test]
fn the_external_tools_action_without_tools_says_where_to_add_one(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::exttools::ExternalTools), cx));
    rig.cx.run_until_parked();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let texts: Vec<String> = overlay.read_with(&rig.cx, |o, _| o.balloons().iter().map(|e| e.text.clone()).collect());
    assert!(texts.iter().any(|t| t.contains("Settings › Tools › External Tools")), "{texts:?}");
}

/// The tools of a group are a submenu of the editor's and the Project view's context menus, and run on that file.
#[gpui_kit::test]
fn the_context_menus_run_a_tool_on_their_own_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n"), ("b.txt", b"two\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (program, arguments) = if cfg!(windows) {
        ("python3", "-c \"import sys; print('on', sys.argv[1])\" $FileName$")
    } else {
        ("sh", "-c 'echo \"on $1\"' tool $FileName$")
    };
    let tool = |name: &str, group: &str, enabled: bool| serde_json::json!({"name": name, "program": program, "arguments": arguments, "group": group, "enabled": enabled});
    let tools = serde_json::json!([tool("Format", "", true), tool("Off", "", false), tool("Lint", "Checks", true)]);
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "externalTools".into(),
        tools.to_string(),
    )
    .unwrap();
    let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        ide_gpui::exttools::grouped(&backend.effective().external_tools),
        [("External Tools".to_owned(), names(&["Format"])), ("Checks".to_owned(), names(&["Lint"]))]
    );
    let root = dunce::canonicalize(rig.project()).unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(root.join("a.txt"), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());

    // The Project view: b.txt, while a.txt is in the editor.
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.until("the files", |cx| tree.read_with(cx, |t, _| t.visible().contains(&"b.txt".to_owned())));
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(root.join("b.txt"), cx);
            t.run_command(100_001, window, cx)
        })
    });
    rig.until("Lint on b.txt", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("on b.txt")))
    });

    // The editor's menu.
    rig.cx.update(|window, cx| {
        window.dispatch_action(Box::new(ide_gpui::exttools::RunExternalTool("Format".into())), cx)
    });
    rig.until("Format on a.txt", |cx| {
        run.read_with(cx, |r, cx| (0..4).filter_map(|i| r.view(i)).any(|v| v.read(cx).text().contains("on a.txt")))
    });
}
