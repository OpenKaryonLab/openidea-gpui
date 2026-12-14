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
