//! The window wears the web version's palettes, switches at run time, and the bundled fonts are known.

mod common;

use common::rig;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{AssetSource as _, Modifiers, TestAppContext};
use ide_gpui::icons::Assets;
use ide_gpui::theme::{self, Palette, Setting};
use ide_gpui::workspace::ToolId;

#[gpui_kit::test]
fn the_kit_reads_the_islands_palettes_and_switches_at_run_time(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (frame, island) = (Palette::of(false).frame, Palette::of(false).island);
    rig.cx.read(|cx| {
        assert_eq!(cx.theme().background, frame);
        assert_eq!(theme::palette(cx).island, island);
        assert_eq!(cx.theme().highlight_theme.style.editor_background, Some(island));
        assert!(!theme::is_dark(cx));
    });
    rig.cx.update(|_, cx| theme::set_setting(Setting { theme: "dark".into(), ..Setting::default() }, false, cx));
    let dark = Palette::of(true);
    rig.cx.read(|cx| {
        assert_eq!(cx.theme().background, dark.frame);
        assert_eq!(theme::palette(cx).island, dark.island);
        assert_eq!(cx.theme().highlight_theme.style.editor_background, Some(dark.island));
        assert!(theme::is_dark(cx));
        assert_eq!(cx.theme().font_family.as_ref(), theme::UI_FONT);
        assert_eq!(cx.theme().mono_font_family.as_ref(), theme::CODE_FONT);
    });
}

#[gpui_kit::test]
fn solarized_dark_recolours_chrome_and_editor_and_is_stored(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.choose_theme("solarized-dark", window, cx)));
    rig.cx.run_until_parked();
    let solarized = Palette::named("solarized-dark", false);
    rig.cx.read(|cx| {
        assert_eq!(theme::palette(cx).island, solarized.island);
        assert_eq!(cx.theme().background, solarized.frame);
        assert_eq!(cx.theme().highlight_theme.style.editor_background, Some(solarized.island));
        assert!(theme::is_dark(cx));
    });
    // The choice survives a restart: the stored appearance names it.
    rig.until("the stored theme", |cx| {
        cx.read(|cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| a.theme == "solarized-dark"))
    });
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.toggle_red_green(window, cx)));
    rig.until("red-green stored", |cx| {
        cx.read(|cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| a.red_green_vision))
    });
    let adjusted = Palette::named("solarized-dark", true);
    rig.cx.read(|cx| assert_eq!(theme::palette(cx).vcs_added, adjusted.vcs_added));
}

#[gpui_kit::test]
fn embedded_icons_rasterise_in_colour(cx: &mut TestAppContext) {
    let rig = rig(cx);
    rig.cx.read(|cx| {
        for path in [
            "ui-icons/expui/fileTypes/rust.svg",
            "ui-icons/expui/fileTypes/rust_dark.svg",
            "ui-icons/expui/toolwindows/project@20x20.svg",
            "ui-icons/openidea/fileTypes/go.svg",
        ] {
            let bytes = Assets.load(path).unwrap().unwrap_or_else(|| panic!("{path} is not embedded"));
            cx.svg_renderer().render_single_frame(&bytes, 2.).unwrap_or_else(|e| panic!("{path}: {e}"));
        }
    });
}

#[gpui_kit::test]
fn a_stripe_button_shows_and_hides_its_tool_window(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let tools = |rig: &common::Rig| rig.ws.read_with(&rig.cx, |w, _| w.open_tools());
    assert_eq!(tools(&rig), (Some(ToolId::Project), None));
    for expected in [Some(ToolId::Terminal), None] {
        let button = rig.cx.debug_bounds("stripe-Terminal").expect("the Terminal stripe button");
        rig.cx.simulate_click(button.center(), Modifiers::default());
        rig.cx.run_until_parked();
        assert_eq!(tools(&rig).1, expected);
    }
}

#[gpui_kit::test]
fn the_close_button_of_the_active_tab_closes_it(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.rs", b"fn a() {}\n")]);
    let file = rig.project().join("a.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let close = rig.cx.debug_bounds("tab-close-0").expect("the close button of the tab");
    rig.cx.simulate_click(close.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len()), 0);
}

#[gpui_kit::test]
fn a_prompt_stands_in_the_middle_of_the_window(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.cx.simulate_input("x");
    rig.cx.run_until_parked();
    let close = rig.cx.debug_bounds("tab-close-0").expect("the close button of the tab");
    rig.cx.simulate_click(close.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let card = rig.cx.debug_bounds("prompt-card").expect("the question about the unsaved file");
    let window = rig.cx.update(|window, _| window.viewport_size());
    assert!(card.top() > gpui_kit::px(0.) && card.bottom() < window.height, "{card:?} in {window:?}");
    assert!((card.center().x - window.width / 2.).abs() < gpui_kit::px(2.), "{card:?} in {window:?}");
    assert!((card.center().y - window.height / 2.).abs() < gpui_kit::px(2.), "{card:?} in {window:?}");
}

#[gpui_kit::test]
fn the_diff_and_the_consoles_wear_the_editor_background_in_both_themes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    for dark in [false, true] {
        let setting = Setting { theme: if dark { "dark" } else { "light" }.into(), ..Setting::default() };
        rig.cx.update(|_, cx| theme::set_setting(setting, false, cx));
        rig.cx.read(|cx| {
            assert_eq!(theme::code_background(cx), Palette::of(dark).island);
            assert_ne!(theme::code_background(cx), cx.theme().background, "not the frame grey");
        });
    }
}

#[gpui_kit::test]
fn structure_stands_below_project_and_both_stay_open(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let button = rig.cx.debug_bounds("stripe-Structure").expect("the Structure stripe button");
    rig.cx.simulate_click(button.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let (left, low) = rig.ws.read_with(&rig.cx, |w, _| (w.open_tools().0, w.open_left_low()));
    assert_eq!((left, low), (Some(ToolId::Project), Some(ToolId::Structure)));
    let project = rig.cx.debug_bounds("island-Project").expect("Project island");
    let structure = rig.cx.debug_bounds("island-Structure").expect("Structure island");
    assert!(structure.top() >= project.bottom());
    rig.cx.simulate_click(button.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| (w.open_tools().0, w.open_left_low())), (Some(ToolId::Project), None));
}

#[gpui_kit::test]
fn the_stripe_starts_with_six_tools_and_the_rest_waits_under_more_tool_windows(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    rig.cx.run_until_parked();
    for shown in
        ["stripe-Project", "stripe-Commit", "stripe-Structure", "stripe-Terminal", "stripe-Problems", "stripe-Git"]
    {
        assert!(rig.cx.debug_bounds(shown).is_some(), "{shown}");
    }
    for hidden in ["stripe-Find", "stripe-Build", "stripe-Run", "stripe-Debug"] {
        assert!(rig.cx.debug_bounds(hidden).is_none(), "{hidden}");
    }
    let more = rig.cx.debug_bounds("stripe-more").expect("the More Tool Windows button");
    rig.cx.simulate_click(more.center(), gpui_kit::Modifiers::default());
    rig.cx.run_until_parked();
    let selector = |tool| {
        let index = ToolId::ALL.iter().position(|&id| id == tool).unwrap();
        Box::leak(format!("stripe-more-menu-{index}").into_boxed_str()) as &'static str
    };
    for tool in [ToolId::Bookmarks, ToolId::MergeRequests, ToolId::Pipelines, ToolId::Hierarchy, ToolId::Cargo] {
        assert!(rig.cx.debug_bounds(selector(tool)).is_some(), "{} waits in More Tool Windows", tool.label());
    }
    let run = rig.cx.debug_bounds(selector(ToolId::Run)).expect("Run in the menu");
    rig.cx.simulate_click(run.center(), gpui_kit::Modifiers::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("stripe-Run").is_some(), "opening a tool adds its button");
}

#[gpui_kit::test]
fn the_context_menu_of_a_stripe_button_hides_it_under_more_tool_windows(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent};
    let mut rig = common::rig(cx);
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds("stripe-Terminal").expect("the Terminal button").center();
    rig.cx.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Right,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    rig.cx.simulate_event(MouseUpEvent {
        position: at,
        button: MouseButton::Right,
        modifiers: Modifiers::default(),
        click_count: 1,
    });
    rig.cx.run_until_parked();
    let hide = rig.cx.debug_bounds("stripe-button-menu-0").expect("Hide in the menu");
    rig.cx.simulate_click(hide.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("stripe-Terminal").is_none());
    assert!(!rig.ws.read_with(&rig.cx, |w, _| w.pinned(ToolId::Terminal)));
}

#[gpui_kit::test]
fn a_background_image_shows_over_the_workbench_and_removing_it_restores_the_plain_background(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let image = rig.dir.path().join("bg.png");
    std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
    assert!(rig.cx.debug_bounds("background-image").is_none());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.set_background_image(Some(image.clone()), window, cx)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("background-image").is_some(), "the image layer is drawn");
    let path = image.to_string_lossy().into_owned();
    rig.until("the stored image", |cx| {
        cx.read(|cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| a.background_image.path == path))
    });
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.set_background_image(None, window, cx)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("background-image").is_none(), "removed");
    rig.until("the image removed from the settings", |cx| {
        cx.read(|cx| ide_gpui::backend::Backend::appearance(cx).is_some_and(|a| a.background_image.path.is_empty()))
    });
}

#[gpui_kit::test]
fn choosing_a_background_image_keeps_other_keys_of_its_settings_table(cx: &mut TestAppContext) {
    let mut rig = common::rig_prepared(cx, &[], false, |project| {
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("settings.toml"), "[appearance.backgroundImage]\nopacity = 30\nfutureKey = 7\n")
            .unwrap();
    });
    let image = rig.dir.path().join("bg.png");
    std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.set_background_image(Some(image.clone()), window, cx)));
    let file = rig.dir.path().join("config/settings.toml");
    let path = image.to_string_lossy().into_owned();
    rig.until("the stored image", |_| std::fs::read_to_string(&file).is_ok_and(|t| t.contains(&path)));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("futureKey = 7"), "{text}");
    assert!(text.contains("opacity = 30"), "{text}");
}

#[gpui_kit::test]
fn the_splash_screen_closes_when_the_window_paints(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    // Looked at before the project window can paint again, which it does whenever the host reports something.
    rig.cx.update(|_, cx| {
        ide_gpui::look::show_splash(cx);
        assert!(ide_gpui::look::splash_open(cx));
        assert_eq!(cx.windows().len(), 2);
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(!rig.cx.read(ide_gpui::look::splash_open));
    assert_eq!(rig.cx.read(|cx| cx.windows().len()), 1, "only the project window is left");
}
