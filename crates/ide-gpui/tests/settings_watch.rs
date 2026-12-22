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

/// The settings poll re-reads the files when they change. Right after Restore Defaults they still hold the layout
/// stored before; the window keeps showing the default one until its own write lands.
#[gpui_kit::test]
fn the_settings_poll_keeps_a_layout_whose_write_has_not_ended(cx: &mut TestAppContext) {
    use ide_gpui::{theme, toolbar};
    let mut rig = common::rig(cx);
    let right = |rig: &mut common::Rig| {
        rig.cx.update(|_, cx| toolbar::layout(cx.global::<theme::Setting>().main_toolbar.as_ref()).right)
    };
    let stored = |rig: &mut common::Rig| {
        rig.ws.read_with(&rig.cx, |w, _| {
            ide_host::ops::project::settings_get_global(&w.backend().host).appearance.main_toolbar
        })
    };
    let mut moved = toolbar::layout(None);
    moved.right.rotate_left(1);
    let layout = moved.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.set_main_toolbar(Some(layout), window, cx)));
    let ws = rig.ws.clone();
    rig.until("the stored layout", |cx| {
        ws.read_with(cx, |w, _| ide_host::ops::project::settings_get_global(&w.backend().host).appearance.main_toolbar)
            .is_some()
    });

    // Restore Defaults, its write slower than the poll (a slow disk).
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.main_toolbar = None;
        theme::set_setting(setting, window.appearance() == gpui_kit::WindowAppearance::Dark, cx);
        theme::store(&backend, cx, |host, w| async move {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            let global = ide_workspace::SettingsScope::Global;
            ide_host::ops::project::settings_set(&host, &w, global, "appearance.mainToolbar".into(), "null".into())
                .map(drop)
        });
    });
    let default = toolbar::layout(None).right;
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while stored(&mut rig).is_some() {
        assert!(std::time::Instant::now() < end, "the default layout was not stored");
        rig.cx.run_until_parked();
        assert_eq!(right(&mut rig), default, "the poll put back the layout stored before");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_ne!(moved.right, default);
    for _ in 0..30 {
        rig.cx.run_until_parked();
        assert_eq!(right(&mut rig), default);
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A hand edit that the poll read while an appearance write ran is applied once that write has ended; the file
/// does not change again after it (the write was done before the edit's reload), so no later poll finds it.
#[gpui_kit::test]
fn a_hand_edit_read_during_an_appearance_write_is_applied_after_it(cx: &mut TestAppContext) {
    use ide_gpui::{theme, toolbar};
    let mut rig = common::rig(cx);
    let right = |rig: &mut common::Rig| {
        rig.cx.update(|_, cx| toolbar::layout(cx.global::<theme::Setting>().main_toolbar.as_ref()).right)
    };
    let mut moved = toolbar::layout(None);
    moved.right.rotate_left(1);
    let layout = moved.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.set_main_toolbar(Some(layout), window, cx)));
    let ws = rig.ws.clone();
    let global = |cx: &gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, _| ide_host::ops::project::settings_get_global(&w.backend().host).appearance)
    };
    rig.until("the stored layout", |cx| global(cx).main_toolbar.is_some());

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.main_toolbar = None;
        theme::set_setting(setting, window.appearance() == gpui_kit::WindowAppearance::Dark, cx);
        theme::store(&backend, cx, |host, w| async move {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            let scope = ide_workspace::SettingsScope::Global;
            ide_host::ops::project::settings_set(&host, &w, scope, "appearance.mainToolbar".into(), "null".into())
                .map(drop)?;
            tokio::time::sleep(Duration::from_millis(2500)).await;
            Ok(())
        });
    });
    let file = rig.dir.path().join("config/settings.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("[appearance]\n"), "{text}");
    std::fs::write(&file, text.replacen("[appearance]\n", "[appearance]\ncompactMode = true\n", 1)).unwrap();

    let default = toolbar::layout(None).right;
    let seen = |rig: &mut common::Rig| {
        rig.ws.read_with(&rig.cx, |w, _| {
            ide_host::ops::project::settings_get_global(&w.backend().host).appearance.compact_mode
        })
    };
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while !seen(&mut rig) {
        assert!(std::time::Instant::now() < end, "the poll did not read the edit");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
    }
    while rig.cx.update(|_, _| theme::storing()) {
        assert!(std::time::Instant::now() < end, "the write did not end");
        rig.cx.run_until_parked();
        if !rig.cx.update(|_, _| theme::storing()) {
            break;
        }
        assert_eq!(right(&mut rig), default, "the poll put back the layout stored before");
        assert!(!rig.cx.update(|_, _| theme::compact()), "the edit was applied while the write ran");
        std::thread::sleep(Duration::from_millis(50));
    }
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !rig.cx.update(|_, _| theme::compact()) {
        assert!(std::time::Instant::now() < end, "the edit was not applied after the write");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(right(&mut rig), default);
}

#[test]
fn schema_mappings_and_server_settings_reconfigure_the_servers_other_keys_do_not() {
    use ide_core::settings::{ComposeFileOverride, JsonSchemaMapping, LanguageServerSettings, Settings};
    let before = Settings::default();
    let follow = |edit: &dyn Fn(&mut Settings)| {
        let mut after = before.clone();
        edit(&mut after);
        use ide_host::ops::project::{changed_keys, reaches_servers};
        changed_keys(&before, &after).iter().any(|k| reaches_servers(k))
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

#[gpui_kit::test]
fn a_hand_edit_of_the_projects_file_changes_its_excluded_folders(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("src/a.txt", b"a\n"), ("gen/b.txt", b"b\n")]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let generated = rig.project().join("gen/b.txt");
    let excluded = |on: bool| {
        let backend = backend.clone();
        let file = generated.clone();
        move |_: &mut gpui_kit::VisualTestContext| {
            backend.host.project(&backend.window).is_ok_and(|p| p.index.files_named("b.txt").contains(&file) != on)
        }
    };
    rig.until("the open project", excluded(false));
    let dir = rig.project().join(".openidea");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("settings.toml"), "[projectStructure]\nexcluded = [\"gen\"]\n").unwrap();
    rig.until("the excluded folder", excluded(true));
}

#[gpui_kit::test]
fn the_recent_projects_limit_trims_the_list_and_zero_keeps_the_default(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    let recent = rig.ws.read_with(&rig.cx, |w, _| w.backend().recent.clone());
    for i in 0..8 {
        recent.touch(&rig.dir.path().join(format!("p{i}")), None).unwrap();
    }
    assert!(recent.list().len() >= 8);
    let config = rig.dir.path().join("config/settings.toml");
    std::fs::write(&config, "[general]\nrecentProjectsLimit = 3\n").unwrap();
    rig.until("the shorter list", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        recent.list().len() == 3
    });
    std::fs::write(&config, "[general]\nrecentProjectsLimit = 0\n").unwrap();
    rig.until("the default", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        recent.max() == 30
    });
}
