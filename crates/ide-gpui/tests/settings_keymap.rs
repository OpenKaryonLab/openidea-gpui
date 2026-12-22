//! Settings › Keymap: a rebinding moves the action to the new key at once after Apply, an existing
//! shortcut asks before it is taken, and Reset to Default brings the original key back.

mod common;

use gpui_kit::{Action, AppContext as _, Entity, TestAppContext};
use ide_gpui::quick::GoToLine;
use ide_gpui::settings::keymap::{KeymapView, keystroke_to_web, web_to_gpui};
use ide_gpui::settings::{Draft, SettingsView};

fn keys_for(rig: &mut common::Rig, action: &dyn Action) -> Vec<String> {
    rig.cx.update(|_, cx| {
        cx.key_bindings()
            .borrow()
            .bindings_for_action(action)
            .map(|b| b.keystrokes().iter().map(|k| keystroke_to_web(k.inner())).collect::<Vec<_>>().join(" "))
            .collect()
    })
}

fn setup(cx: &mut TestAppContext) -> (common::Rig, Entity<Draft>, Entity<KeymapView>) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let settings = rig.cx.update(|window, cx| cx.new(|cx| SettingsView::new(backend, window, cx)));
    let draft = settings.read_with(&rig.cx, |v, _| v.draft.clone());
    let d = draft.clone();
    let view = rig.cx.update(|window, cx| cx.new(|cx| KeymapView::new(d, window, cx)));
    (rig, draft, view)
}

fn apply(rig: &mut common::Rig, draft: &Entity<Draft>) {
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    let draft = draft.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("Apply", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
}

#[test]
fn shortcuts_convert_between_the_web_and_the_key_binding_spelling() {
    assert_eq!(web_to_gpui("Meta+Shift+O").as_deref(), Some("cmd-shift-o"));
    assert_eq!(web_to_gpui("Meta+-").as_deref(), Some("cmd--"));
    assert_eq!(web_to_gpui("Ctrl+Alt+Shift+Down").as_deref(), Some("ctrl-alt-shift-down"));
    assert_eq!(web_to_gpui("Shift Shift"), None);
    assert_eq!(web_to_gpui("Button4"), None);
    let k = gpui_kit::Keystroke::parse("cmd-alt-f7").unwrap();
    assert_eq!(keystroke_to_web(&k), "Meta+Alt+F7");
}

#[gpui_kit::test]
fn rebinding_go_to_line_moves_it_to_the_new_key(cx: &mut TestAppContext) {
    let (mut rig, draft, view) = setup(cx);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Meta+L"]);
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.remove_key("navigate.gotoLine", "Meta+L", cx);
            v.assign("navigate.gotoLine", "Ctrl+Alt+L".into(), window, cx);
        })
    });
    assert!(!view.read_with(&rig.cx, |v, _| v.has_conflict()));
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Meta+L"], "nothing changes before Apply");
    apply(&mut rig, &draft);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Ctrl+Alt+L"]);
    let text = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(text.contains("\"navigate.gotoLine\" = [\"Ctrl+Alt+L\"]"), "{text}");

    // In the editor: the old key does nothing, the new one opens Go to Line.
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let editor = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = editor.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    rig.cx.simulate_keystrokes("cmd-l");
    rig.cx.run_until_parked();
    assert!(!quick.read_with(&rig.cx, |q, _| q.is_open()), "the old key does nothing");
    rig.cx.simulate_keystrokes("ctrl-alt-l");
    rig.cx.run_until_parked();
    assert!(quick.read_with(&rig.cx, |q, _| q.is_open()), "the new key opens Go to Line");
}

#[gpui_kit::test]
fn an_assigned_shortcut_asks_and_remove_takes_it_from_the_other_action(cx: &mut TestAppContext) {
    let (mut rig, draft, view) = setup(cx);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.assign("navigate.gotoLine", "Meta+B".into(), window, cx)));
    assert!(view.read_with(&rig.cx, |v, _| v.has_conflict()), "Meta+B is Go to Declaration's");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.resolve(Some(true), cx)));
    let overrides = rig.cx.update(|_, cx| view.read(cx).overrides(cx));
    assert_eq!(overrides["navigate.gotoLine"], ["Meta+L", "Meta+B"]);
    assert!(overrides["navigate.declaration"].is_empty());
    apply(&mut rig, &draft);
    assert!(keys_for(&mut rig, &gpui_kit::component::input::GoToDefinition).is_empty());
}

#[gpui_kit::test]
fn reset_to_default_restores_the_original_key(cx: &mut TestAppContext) {
    let (mut rig, draft, view) = setup(cx);
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.remove_key("navigate.gotoLine", "Meta+L", cx);
            v.assign("navigate.gotoLine", "Ctrl+Alt+L".into(), window, cx);
        })
    });
    apply(&mut rig, &draft);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Ctrl+Alt+L"]);
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.reset("navigate.gotoLine", cx)));
    apply(&mut rig, &draft);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Meta+L"]);
}

#[gpui_kit::test]
fn the_save_all_row_is_bound_to_save_all(cx: &mut TestAppContext) {
    let (mut rig, _draft, _view) = setup(cx);
    let mut keys = keys_for(&mut rig, &ide_gpui::workspace::SaveAll);
    keys.sort();
    let expected: &[&str] = if cfg!(target_os = "macos") { &["Meta+S"] } else { &["Ctrl+S", "Meta+S"] };
    assert_eq!(keys, expected);
}

#[gpui_kit::test]
fn the_selected_custom_keymap_supplies_and_receives_the_overrides(cx: &mut TestAppContext) {
    let (mut rig, draft, view) = setup(cx);
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            let scope = ide_gpui::settings::PageScope::Global;
            d.set("keymap", serde_json::json!("custom.mine"), scope, cx);
            let mine = serde_json::json!({"custom.mine": {"name": "Mine", "parent": "intellij-macos",
                "overrides": {"navigate.gotoLine": ["Ctrl+Alt+L"]}}});
            d.set("customKeymaps", mine, scope, cx);
        })
    });
    apply(&mut rig, &draft);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Ctrl+Alt+L"]);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.assign("navigate.gotoLine", "Ctrl+Alt+K".into(), window, cx)));
    apply(&mut rig, &draft);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Ctrl+Alt+L", "Ctrl+Alt+K"]);
    let text = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(!text.contains("keymapOverrides") && text.contains("Ctrl+Alt+K"), "{text}");
}

#[gpui_kit::test]
fn applying_from_a_second_settings_window_keeps_the_first_windows_shortcut(cx: &mut TestAppContext) {
    let (mut rig, draft_a, view_a) = setup(cx);
    // Window B opens before A applies: it read the keymap without A's change.
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let settings = rig.cx.update(|window, cx| cx.new(|cx| SettingsView::new(backend, window, cx)));
    let draft_b = settings.read_with(&rig.cx, |v, _| v.draft.clone());
    let d = draft_b.clone();
    let view_b = rig.cx.update(|window, cx| cx.new(|cx| KeymapView::new(d, window, cx)));

    rig.cx.update(|window, cx| {
        view_a.update(cx, |v, cx| v.assign("navigate.gotoLine", "Ctrl+Alt+F10".into(), window, cx))
    });
    apply(&mut rig, &draft_a);
    rig.cx.update(|window, cx| view_b.update(cx, |v, cx| v.assign("view.zoomIn", "Ctrl+Alt+F11".into(), window, cx)));
    apply(&mut rig, &draft_b);

    let text = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(text.contains("Ctrl+Alt+F10"), "A's shortcut survives B's Apply: {text}");
    assert!(text.contains("Ctrl+Alt+F11"), "{text}");
    assert!(keys_for(&mut rig, &GoToLine).contains(&"Ctrl+Alt+F10".to_owned()));
}

#[gpui_kit::test]
fn reset_ide_zoom_has_the_menu_id_and_keeps_a_shortcut_saved_under_the_old_one(cx: &mut TestAppContext) {
    let (mut rig, _, _) = setup(cx);
    let ids: Vec<&str> = ide_gpui::keymap::keymap_actions().iter().map(|a| a.id).collect();
    assert!(ids.contains(&"view.resetZoom") && !ids.contains(&"view.zoomReset"), "{ids:?}");

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let old = serde_json::json!({ "view.zoomReset": ["Ctrl+Alt+9"] }).to_string();
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::SettingsScope::Global,
        "keymapOverrides".into(),
        old,
    )
    .unwrap();
    rig.cx.update(|_, cx| ide_gpui::settings::keymap::sync(cx));
    assert_eq!(keys_for(&mut rig, &ide_gpui::viewopts::ZoomIdeReset), ["Ctrl+Alt+9"]);
}

fn choose(rig: &mut common::Rig, draft: &Entity<Draft>, keymap: &str) {
    let scope = ide_gpui::settings::PageScope::Global;
    rig.cx.update(|_, cx| draft.update(cx, |d, cx| d.set("keymap", serde_json::json!(keymap), scope, cx)));
    apply(rig, draft);
}

#[gpui_kit::test]
fn choosing_a_keymap_rebinds_the_actions_and_default_brings_the_own_keys_back(cx: &mut TestAppContext) {
    use gpui_kit::component::input::GoToDefinition;
    let (mut rig, draft, view) = setup(cx);
    let vscode = if cfg!(target_os = "macos") { "vscode-macos" } else { "vscode-windows" };
    choose(&mut rig, &draft, vscode);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Ctrl+G"]);
    assert_eq!(keys_for(&mut rig, &GoToDefinition), ["F12"]);
    assert_eq!(rig.cx.update(|_, cx| view.read(cx).keys("navigate.gotoLine", cx)), ["Ctrl+G"]);

    // The user's own shortcut goes on top, and removing it returns to the chosen keymap's.
    rig.cx
        .update(|window, cx| view.update(cx, |v, cx| v.assign("navigate.gotoLine", "Ctrl+Alt+F9".into(), window, cx)));
    apply(&mut rig, &draft);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Ctrl+G", "Ctrl+Alt+F9"]);
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.reset("navigate.gotoLine", cx)));
    choose(&mut rig, &draft, ide_gpui::settings::keymap::PRESETS[0].0);
    assert_eq!(keys_for(&mut rig, &GoToLine), ["Meta+L"]);
}

#[gpui_kit::test]
fn every_offered_keymap_is_bundled(cx: &mut TestAppContext) {
    let (mut rig, draft, view) = setup(cx);
    for (id, name) in &ide_gpui::settings::keymap::PRESETS[1..] {
        let scope = ide_gpui::settings::PageScope::Global;
        rig.cx.update(|_, cx| draft.update(cx, |d, cx| d.set("keymap", serde_json::json!(id), scope, cx)));
        let keys = |action: &str, rig: &mut common::Rig| rig.cx.update(|_, cx| view.read(cx).keys(action, cx));
        assert!(!keys("navigate.declaration", &mut rig).is_empty(), "{name}: the keymap is in the bundled data");
        assert_ne!(keys("navigate.declaration", &mut rig), keys("navigate.gotoLine", &mut rig), "{name}");
    }
}

#[test]
fn the_editing_and_font_size_ids_of_idea_name_actions_of_the_keymap() {
    let actions = ide_gpui::keymap::keymap_actions();
    for idea in ["Duplicate", "JoinLines", "ToggleCase", "IncreaseFontSize", "DecreaseFontSize", "ResetFontSize"] {
        let id = ide_host::ops::settings_import::action_id(&format!("Editor{idea}"));
        assert!(actions.iter().any(|a| Some(a.id) == id), "Editor{idea}: {id:?}");
    }
}
