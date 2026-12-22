//! Workspace-wide keys stay out of terminals and of panels they do not belong to.

use gpui_kit::{KeyContext, Keystroke, TestAppContext};

fn bound(cx: &mut TestAppContext, key: &'static str, contexts: &[&'static str]) -> Option<String> {
    cx.update(|cx| {
        ide_gpui::keymap::bind(cx);
        let stack: Vec<KeyContext> = contexts.iter().map(|c| KeyContext::parse(c).unwrap()).collect();
        let keymap = cx.key_bindings();
        let (found, _) = keymap.borrow().bindings_for_input(&[Keystroke::parse(key).unwrap()], &stack);
        found.first().map(|b| b.action().name().to_owned())
    })
}

#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn ctrl_shortcuts_keep_terminal_control_keys_and_bookmarks(cx: &mut TestAppContext) {
    for (key, action) in [
        ("ctrl-s", "SaveAll"),
        ("ctrl-w", "CloseTab"),
        ("ctrl-shift-o", "OpenFile"),
        ("ctrl-e", "RecentFiles"),
        ("alt-home", "NavigationBar"),
        ("ctrl-alt-shift-o", "OpenFolder"),
        ("ctrl-shift-a", "SearchActions"),
        ("ctrl-shift-f", "FindInFiles"),
    ] {
        assert!(bound(cx, key, &["Workspace"]).is_some_and(|n| n.ends_with(action)), "{key}");
    }
    for (key, action) in [
        ("ctrl-f", "FindInFile"),
        ("ctrl-/", "CommentLine"),
        ("alt-shift-insert", "ToggleColumnMode"),
        ("ctrl-shift-8", "ToggleMnemonic8"),
    ] {
        assert!(bound(cx, key, &["Workspace", "Input mode=editor"]).is_some_and(|n| n.ends_with(action)), "{key}");
    }
    for key in ["ctrl-s", "ctrl-w", "ctrl-f", "ctrl-e"] {
        assert_eq!(bound(cx, key, &["Workspace", "Terminal"]), None, "{key} in a terminal");
    }
}

/// The Windows / Linux column of docs/en/reference/shortcuts.mdx.
#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn the_documented_ctrl_shortcuts_work_without_the_super_key(cx: &mut TestAppContext) {
    for (key, action) in [
        ("ctrl-n", "OpenClass"),
        ("ctrl-shift-n", "OpenFile"),
        ("ctrl-b", "GoToDefinition"),
        ("ctrl-alt-left", "NavBack"),
        ("ctrl-alt-l", "FormatDocument"),
        ("ctrl-shift-e", "RecentLocations"),
        ("ctrl-k", "GitCommit"),
        ("ctrl-shift-k", "GitPush"),
        ("ctrl-f8", "ToggleBreakpoint"),
        ("ctrl-f9", "BuildProject"),
        ("shift-f10", "RunSelected"),
        ("alt-1", "ViewProject"),
    ] {
        for contexts in [&["Workspace"][..], &["Workspace", "Input mode=editor"]] {
            assert!(bound(cx, key, contexts).is_some_and(|n| n.ends_with(action)), "{key} in {contexts:?}");
        }
    }
    for (key, action) in [
        ("ctrl-p", "ParameterInfo"),
        ("alt-insert", "GenerateCode"),
        ("ctrl-alt-v", "RefactorVariable"),
        ("ctrl-shift-u", "ToggleCase"),
        ("ctrl-f6", "RefactorSignature"),
    ] {
        assert!(bound(cx, key, &["Workspace", "Input mode=editor"]).is_some_and(|n| n.ends_with(action)), "{key}");
    }
    // The keys that already had an action keep it.
    for (key, action) in [("ctrl-g", "AddNextOccurrence"), ("ctrl-t", "RefactorThis"), ("ctrl-o", "OverrideMethods")] {
        assert!(bound(cx, key, &["Workspace", "Input mode=editor"]).is_some_and(|n| n.ends_with(action)), "{key}");
    }
    for key in ["ctrl-n", "ctrl-b", "ctrl-u", "ctrl-k", "ctrl-\\", "f11", "alt-1", "alt-0"] {
        assert_eq!(bound(cx, key, &["Workspace", "Terminal"]), None, "{key} in a terminal");
    }
}

#[gpui_kit::test]
fn rerun_debug_is_bound_in_the_debug_panel_only(cx: &mut TestAppContext) {
    assert!(bound(cx, "cmd-r", &["Workspace", "DebugPanel"]).is_some_and(|n| n.ends_with("RerunDebug")));
    assert_eq!(bound(cx, "cmd-r", &["Workspace", "Tree"]), None);
    assert_eq!(bound(cx, "cmd-r", &["Workspace", "Terminal"]), None);
}

#[gpui_kit::test]
fn a_terminal_keeps_the_keys_of_the_hierarchy_and_the_bookmarks(cx: &mut TestAppContext) {
    for key in ["ctrl-h", "ctrl-alt-h", "f3", "alt-f3", "ctrl-0", "ctrl-5", "ctrl-shift-9"] {
        assert!(bound(cx, key, &["Workspace"]).is_some(), "{key} in the workspace");
        assert_eq!(bound(cx, key, &["Workspace", "Terminal"]), None, "{key} in a terminal");
    }
}

/// Ctrl+Left and Ctrl+Right switch editor tabs, but in a shell they move by word.
#[gpui_kit::test]
fn a_terminal_keeps_ctrl_left_and_right_for_its_word_motion(cx: &mut TestAppContext) {
    for key in ["ctrl-left", "ctrl-right"] {
        assert!(bound(cx, key, &["Workspace"]).is_some_and(|n| n.ends_with("Tab")), "{key} in the workspace");
        assert_eq!(bound(cx, key, &["Workspace", "Terminal"]), None, "{key} in a terminal");
    }
}

#[gpui_kit::test]
fn cmd_t_pulls_in_the_workspace_and_opens_a_tab_in_a_terminal(cx: &mut TestAppContext) {
    assert!(bound(cx, "cmd-t", &["Workspace"]).is_some_and(|n| n.ends_with("GitPull")));
    assert!(bound(cx, "cmd-t", &["Workspace", "Terminal"]).is_some_and(|n| n.ends_with("NewTab")));
    assert!(bound(cx, "cmd-f", &["Workspace", "Terminal"]).is_some_and(|n| n.ends_with("Find")));
}

#[gpui_kit::test]
fn shifted_punctuation_and_the_ide_zoom_match_what_macos_delivers(cx: &mut TestAppContext) {
    for (key, action) in [
        ("ctrl->", "IncreaseFontSize"),
        ("ctrl-<", "DecreaseFontSize"),
        ("ctrl-alt-=", "ZoomIdeIn"),
        ("ctrl-alt--", "ZoomIdeOut"),
        ("ctrl-alt-0", "ZoomIdeReset"),
        ("cmd-}", "NextTab"),
        ("cmd-{", "PrevTab"),
    ] {
        assert!(bound(cx, key, &["Workspace"]).is_some_and(|n| n.ends_with(action)), "{key}");
    }
    assert!(bound(cx, "ctrl-?", &["Workspace", "Input mode=editor"]).is_some_and(|n| n.ends_with("CommentBlock")));
}

#[gpui_kit::test]
fn execute_selection_is_bound_in_python_editors_and_the_console_only(cx: &mut TestAppContext) {
    let python = ["Workspace", "PythonEditor", "Input mode=editor"];
    assert!(bound(cx, "alt-shift-e", &python).is_some_and(|n| n.ends_with("ExecuteSelectionInPythonConsole")));
    assert!(
        bound(cx, "alt-shift-e", &["Workspace", "PythonConsole", "Input"])
            .is_some_and(|n| n.ends_with("ExecuteSelectionInPythonConsole"))
    );
    assert_eq!(bound(cx, "alt-shift-e", &["Workspace", "Input mode=editor"]), None);
}

#[gpui_kit::test]
fn execute_selection_in_irb_console_is_bound_in_ruby_editors_only(cx: &mut TestAppContext) {
    let plain = ["Workspace", "Input mode=editor"];
    let ruby = ["Workspace", "RubyEditor", "Input mode=editor"];
    assert_eq!(bound(cx, "alt-shift-e", &plain), None);
    assert!(bound(cx, "alt-shift-e", &ruby).is_some_and(|n| n.ends_with("ExecuteSelectionInIrbConsole")));
}

#[gpui_kit::test]
fn execute_selection_in_rust_console_is_bound_in_rust_editors_only(cx: &mut TestAppContext) {
    let plain = ["Workspace", "Input mode=editor"];
    let rust = ["Workspace", "RustEditor", "Input mode=editor"];
    assert_eq!(bound(cx, "alt-shift-e", &plain), None);
    assert!(bound(cx, "alt-shift-e", &rust).is_some_and(|n| n.ends_with("ExecuteSelectionInRustConsole")));
}

#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn ctrl_f2_stops_the_run_and_the_debugger_and_is_the_key_menus_show(cx: &mut TestAppContext) {
    use gpui_kit::Action;
    let ctrl_f2 = Keystroke::parse("ctrl-f2").unwrap();
    let (stops, shown) = cx.update(|cx| {
        ide_gpui::keymap::bind(cx);
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let (found, _) =
            keymap.bindings_for_input(std::slice::from_ref(&ctrl_f2), &[KeyContext::parse("Workspace").unwrap()]);
        let stops: Vec<String> =
            found.iter().map(|b| b.action().name().rsplit("::").next().unwrap().to_owned()).collect();
        let first =
            |action: &dyn Action| keymap.bindings_for_action(action).next().map(|b| b.keystrokes()[0].inner().clone());
        (stops, [first(&ide_gpui::menus::StopSelected), first(&ide_gpui::debug::StopDebug)])
    });
    assert!(stops.contains(&"StopSelected".to_owned()) && stops.contains(&"StopDebug".to_owned()), "{stops:?}");
    assert_eq!(shown, [Some(ctrl_f2.clone()), Some(ctrl_f2)]);
}
