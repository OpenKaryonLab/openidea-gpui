//! A hand edit of the app's `settings.toml` reaches the open editors without a restart.

mod common;

use gpui_kit::TestAppContext;
use std::time::Duration;

#[gpui_kit::test]
fn a_hand_edit_of_settings_toml_shows_whitespace_in_an_open_editor(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a b\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    assert!(!rig.cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx))[1]);

    std::fs::write(rig.dir.path().join("config/settings.toml"), "[editor]\nshowWhitespace = true\n").unwrap();
    rig.until("the edit", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx))[1]
    });
}

#[gpui_kit::test]
fn an_empty_or_broken_settings_file_keeps_the_previous_settings(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a b\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let config = rig.dir.path().join("config/settings.toml");
    std::fs::write(&config, "[editor]\nshowWhitespace = true\n").unwrap();
    rig.until("the edit", |cx| cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx))[1]);

    for broken in ["", "[editor\nshowWhitespace = "] {
        std::fs::write(&config, broken).unwrap();
        for _ in 0..30 {
            rig.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(rig.cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx))[1], "{broken:?}");
    }
}

#[gpui_kit::test]
fn a_broken_global_file_is_kept_when_the_project_file_changes_later(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a b\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let global = rig.dir.path().join("config/settings.toml");
    std::fs::write(&global, "[editor]\nshowWhitespace = true\n").unwrap();
    rig.until("the edit", |cx| cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx))[1]);

    std::fs::write(&global, "[editor\nshowWhitespace = ").unwrap();
    let settle = |rig: &mut common::Rig| {
        for _ in 0..30 {
            rig.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    settle(&mut rig);
    std::fs::create_dir_all(rig.project().join(".openidea")).unwrap();
    std::fs::write(rig.project().join(".openidea/settings.toml"), "[editor]\ntabSize = 2\n").unwrap();
    settle(&mut rig);
    assert!(rig.cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx))[1]);
}

#[test]
fn schema_mappings_and_server_settings_reconfigure_the_servers_other_keys_do_not() {
    use ide_core::settings::{ComposeFileOverride, JsonSchemaMapping, LanguageServerSettings, Settings};
    let before = Settings::default();
    let follow = |edit: &dyn Fn(&mut Settings)| {
        let mut after = before.clone();
        edit(&mut after);
        ide_gpui::backend::servers_follow(&before, &after)
    };
    assert!(follow(&|s| s.json_schemas.push(JsonSchemaMapping {
        name: "config".into(),
        schema: "schema.json".into(),
        files: vec!["config.yaml".into()],
    })));
    assert!(follow(&|s| {
        s.files.schema_overrides.insert("ci.yml".into(), "ci.json".into());
    }));
    assert!(follow(&|s| {
        s.files.compose_file_overrides.insert("stack.yml".into(), ComposeFileOverride::Kept);
    }));
    assert!(follow(&|s| {
        s.language_servers.insert("yaml-language-server".into(), LanguageServerSettings::default());
    }));
    assert!(follow(&|s| {
        s.languages.go.analyses.insert("unusedresult".into(), false);
    }));
    assert!(!follow(&|s| s.editor.show_whitespace = true));
    assert!(!follow(&|_| {}));
}
