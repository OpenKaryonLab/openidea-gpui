//! Plugins: String Tools (a real WebAssembly plugin) installs from the Plugins page after its consent question, its
//! commands appear in Find Action and edit the selection, Disable takes them away, and an IntelliJ theme imports as a
//! theme plugin the IDE switches to.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::everywhere::{Everywhere, Sec, Tab};
use ide_gpui::plugins::{self, PluginsPage};
use ide_gpui::theme;
use std::path::PathBuf;

const STRING_TOOLS: &str = "openidea.string-tools";
const CAMEL_CASE: &str = "String Tools: To camelCase";

const THEME: &str = r##"{
  "name": "Harbor Owl",
  "dark": true,
  "author": "Example",
  "colors": { "deep": "#0B2942", "card": "#102E4A" },
  "ui": {
    "*": { "background": "deep" },
    "ToolWindow": { "background": "card" },
    "Label": { "foreground": "#D6DEEB" }
  }
}"##;

fn string_tools() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/official/string-tools")
}

fn commands(rig: &Rig) -> Vec<String> {
    rig.cx.read(|cx| plugins::commands(cx).into_iter().map(|c| c.title()).collect())
}

fn find_action(rig: &mut Rig, query: &str) -> Entity<Everywhere> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.search_everywhere(Tab::Actions, window, cx)));
    rig.cx.run_until_parked();
    let e = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    rig.cx.simulate_input(query);
    rig.cx.run_until_parked();
    e
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_plugin_installs_runs_from_find_action_and_disables(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("names.txt", b"hello world\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    let page: Entity<PluginsPage> = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    let p = page.clone();
    rig.until("the installed list", |cx| p.read_with(cx, |p, _| p.snapshot.is_some()));
    assert!(page.read_with(&rig.cx, |p, _| p.snapshot.as_ref().unwrap().plugins.iter().all(|p| p.id != STRING_TOOLS)));
    assert!(!commands(&rig).iter().any(|c| c == CAMEL_CASE));

    // Install from Disk asks first: the package is unsigned and wants to read and edit the editor's text.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(string_tools(), window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the consent question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    overlay.read_with(&rig.cx, |o, _| {
        assert_eq!(o.title(), Some("Install String Tools 0.1.0?"));
        let body = o.body().unwrap();
        assert!(body.contains("editor.read") && body.contains("editor.write"), "{body}");
        assert!(body.contains("not signed"), "{body}");
        assert_eq!(o.labels(), ["Install", "Cancel"]);
    });
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    rig.until("its commands", |cx| cx.read(|cx| plugins::commands(cx).iter().any(|c| c.title() == CAMEL_CASE)));
    let p = page.clone();
    rig.until("the plugin on the page", |cx| {
        p.read_with(cx, |p, _| p.snapshot.as_ref().is_some_and(|s| s.plugins.iter().any(|p| p.id == STRING_TOOLS)))
    });

    // Find Action lists the command with its plugin; choosing it runs it on the selection.
    let file = rig.project().join("names.txt");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selections(&[(0..11, false)], cx)));
    let e = find_action(&mut rig, "camelcase");
    let row = e.read_with(&rig.cx, |e, _| {
        let actions = e.entries(Sec::Actions);
        let row = actions.iter().position(|a| a.label == CAMEL_CASE).expect("the plugin command is listed");
        assert_eq!(actions[row].detail, "String Tools");
        row
    });
    rig.cx.update(|window, cx| e.update(cx, |e, cx| e.choose(row, window, cx)));
    let s = state.clone();
    rig.until("the edit", |cx| s.read_with(cx, |s, _| s.text() == "helloWorld\n"));

    // Disable on the Plugins page: the commands go without a restart.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    click(&mut rig, "plugin-toggle-openidea.string-tools");
    rig.until("no commands", |cx| cx.read(|cx| !plugins::commands(cx).iter().any(|c| c.title() == CAMEL_CASE)));
    let p = page.clone();
    rig.until("Disabled on the page", |cx| {
        p.read_with(cx, |p, _| {
            p.snapshot.as_ref().is_some_and(|s| s.plugins.iter().any(|p| p.id == STRING_TOOLS && !p.enabled))
        })
    });
}

#[gpui_kit::test]
fn an_intellij_theme_imports_and_becomes_the_theme(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    rig.trust();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("HarborOwl.theme.json");
    std::fs::write(&file, THEME).unwrap();
    let before = rig.cx.read(|cx| theme::palette(cx).frame);
    let deep = theme::css_color("#0b2942").unwrap();
    assert_ne!(before, deep);

    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.import_intellij_theme(file, cx)));
    rig.until("the imported colours", |cx| cx.read(|cx| theme::palette(cx).frame == deep));
    rig.cx.read(|cx| {
        assert_eq!(theme::palette(cx).island, theme::css_color("#102e4a").unwrap());
        assert_eq!(theme::palette(cx).fg, theme::css_color("#d6deeb").unwrap());
    });
    let appearance = rig.cx.read(ide_gpui::backend::Backend::appearance).unwrap();
    assert_eq!(appearance.theme, "plugin:intellij.harbor-owl/harbor-owl", "the appearance setting names it");
    let syntax = rig.cx.read(|cx| format!("{:?}", theme::highlight(cx).style.syntax));
    rig.cx.update(|_, cx| {
        theme::set_plugin_theme(None, cx);
        theme::set_setting(theme::Setting { theme: "dark".into(), ..theme::Setting::default() }, true, cx);
    });
    let islands_dark = rig.cx.read(|cx| format!("{:?}", theme::highlight(cx).style.syntax));
    let light = rig.cx.update(|_, cx| {
        theme::set_setting(theme::Setting { theme: "light".into(), ..theme::Setting::default() }, false, cx);
        format!("{:?}", theme::highlight(cx).style.syntax)
    });
    assert_eq!(syntax, islands_dark, "a dark plugin theme takes the dark syntax colours");
    assert_ne!(syntax, light);
}

#[gpui_kit::test]
fn an_imported_theme_wins_over_sync_with_os(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, |host, w| async move {
            let global = ide_workspace::SettingsScope::Global;
            ide_host::ops::project::settings_set(&host, &w, global, "appearance.syncWithOs".into(), "true".into())
                .map(drop)
        })
    });
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = done.clone();
    rig.cx.update(|_, cx| {
        cx.spawn(async move |_| flag.store(task.await.is_ok(), std::sync::atomic::Ordering::SeqCst)).detach()
    });
    rig.until("Sync with OS on", |cx| {
        done.load(std::sync::atomic::Ordering::SeqCst)
            && cx.read(|cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| a.sync_with_os))
    });
    rig.cx.update(|_, cx| {
        let setting = theme::Setting { sync_with_os: true, ..theme::Setting::default() };
        theme::set_setting(setting, false, cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("HarborOwl.theme.json");
    std::fs::write(&file, THEME).unwrap();
    let deep = theme::css_color("#0b2942").unwrap();
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.import_intellij_theme(file, cx)));
    rig.until("the imported colours", |cx| cx.read(|cx| theme::palette(cx).frame == deep));
    let appearance = rig.cx.read(ide_gpui::backend::Backend::appearance).unwrap();
    assert!(!appearance.sync_with_os, "the explicit choice ends Sync with OS");
}

#[gpui_kit::test]
fn a_selected_manifest_installs_its_folder(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(string_tools().join("plugin.toml"), window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the consent question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.title(), Some("Install String Tools 0.1.0?")));
}

#[gpui_kit::test]
fn a_plugin_command_does_not_run_in_a_restricted_project(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("names.txt", b"hello world\n")]);
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    plugins.install_from_dir(&string_tools(), &ide_host::plugins::Consent::all()).unwrap();
    rig.cx.update(|_, cx| {
        plugins::choose_command(Some(serde_json::json!({"plugin": STRING_TOOLS, "command": "camel-case"})), cx)
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.run_plugin_command(cx)));
    let ws = rig.ws.clone();
    rig.until("the refusal", |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).notice().is_some_and(|(_, t)| t.contains("Restricted Mode")))
    });
}

/// A theme plugin's editor colours come with its theme, and stay when they are chosen as the colour scheme.
#[gpui_kit::test]
fn a_theme_plugin_paints_the_editor_and_offers_its_colours_as_a_scheme(cx: &mut TestAppContext) {
    const SCHEME: &str = "plugin-scheme:openidea.harbor-night/harbor-night";
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    rig.trust();
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).expect("a plugin host");
    let keyword = |rig: &Rig| {
        rig.cx.read(|cx| theme::highlight(cx).style.syntax.style_in("java", "keyword").and_then(|s| s.color))
    };
    let own = theme::css_color("#e0a46e");
    let islands = keyword(&rig);
    assert_ne!(islands, own);

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/official/harbor-night");
    host.install_from_dir(&dir, &ide_host::plugins::Consent::all()).unwrap();
    rig.until("the scheme", |cx| {
        cx.read(|cx| theme::plugin_schemes(cx).contains(&(SCHEME.into(), "Harbor Night".into())))
    });
    assert_eq!(keyword(&rig), islands, "installing a theme changes nothing yet");

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| plugins::use_theme(&backend, "openidea.harbor-night", "harbor-night", cx));
    rig.until("the theme's syntax colours", |cx| {
        cx.read(|cx| theme::highlight(cx).style.syntax.style_in("java", "keyword").and_then(|s| s.color) == own)
    });

    let set = |rig: &mut Rig, theme: &str, scheme: &str| {
        let setting = theme::Setting { theme: theme.into(), color_scheme: scheme.into(), ..theme::Setting::default() };
        rig.cx.update(|_, cx| theme::set_setting(setting, false, cx));
    };
    set(&mut rig, "light", "theme-default");
    assert_eq!(keyword(&rig), islands);
    set(&mut rig, "light", SCHEME);
    assert_eq!(keyword(&rig), own, "the scheme under another theme");
    host.set_enabled("openidea.harbor-night", false).unwrap();
    rig.until("the scheme gone", |cx| cx.read(|cx| theme::plugin_schemes(cx).is_empty()));
    assert_eq!(keyword(&rig), islands, "the theme's own scheme while the plugin is off");
}

/// A theme's image shows while the theme is selected and the user has none of their own.
#[gpui_kit::test]
fn a_theme_brings_its_background_image(cx: &mut TestAppContext) {
    use ide_core::settings::BackgroundImageSettings;
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let image = |path: &str| BackgroundImageSettings { path: path.into(), ..Default::default() };
    rig.cx.update(|_, cx| {
        let of = |theme: &str, own: &str| theme::Setting {
            theme: theme.into(),
            background: image(own),
            ..theme::Setting::default()
        };
        theme::set_plugin_theme(
            Some(theme::PluginTheme {
                reference: "plugin:p/t".into(),
                name: "T".into(),
                dark: true,
                tokens: Default::default(),
                background: Some(BackgroundImageSettings { opacity: 40, ..image("/pkg/bg.png") }),
            }),
            cx,
        );
        theme::set_setting(of("plugin:p/t", ""), true, cx);
        let shown = theme::background_image(cx);
        assert_eq!((shown.path.as_str(), shown.opacity), ("/pkg/bg.png", 40));
        theme::set_setting(of("plugin:p/t", "/me.png"), true, cx);
        assert_eq!(theme::background_image(cx).path, "/me.png");
        theme::set_setting(of("dark", ""), true, cx);
        assert_eq!(theme::background_image(cx).path, "");
    });
}
