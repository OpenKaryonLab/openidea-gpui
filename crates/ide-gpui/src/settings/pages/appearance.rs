//! Appearance & Behavior (web: `pages/behavior.tsx`): theme, UI font, zoom, compact mode, main
//! toolbar and status bar; System Settings › Local History.

use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    Window, div,
};
use serde_json::Value as Json;

const THEMES: &[(&str, &str)] = &[("light", "Islands Light"), ("dark", "Islands Dark")];

const FILLS: &[(&str, &str)] =
    &[("scale", "Fill the window"), ("plain", "Original size"), ("tile", "Repeat over the window")];

const ANCHORS: &[(&str, &str)] = &[
    ("center", "Center"),
    ("top-left", "Top left"),
    ("top", "Top"),
    ("top-right", "Top right"),
    ("left", "Left"),
    ("right", "Right"),
    ("bottom-left", "Bottom left"),
    ("bottom", "Bottom"),
    ("bottom-right", "Bottom right"),
];

/// The notifications "Don't Show Again" was chosen for, each with a button that shows it again.
fn muted(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let data = draft.read(cx).backend().dirs.data.clone();
    let muted = crate::theme::palette(cx).fg_muted;
    let list = crate::mutes::list(&data);
    if list.is_empty() {
        return div().text_color(muted).child(crate::locale::text("No hidden notifications")).into_any_element();
    }
    let rows = list.into_iter().enumerate().map(|(i, entry)| {
        let scope: SharedString = match &entry.project {
            Some(root) => root.display().to_string().into(),
            None => crate::locale::text("All projects"),
        };
        let data = data.clone();
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_none().child(entry.topic.name.clone()))
            .child(div().flex_1().min_w_0().truncate().text_color(muted).child(scope))
            .child(
                Button::new(("muted-restore", i))
                    .debug_selector(move || format!("muted-restore-{i}"))
                    .label(crate::locale::text("Show Again"))
                    .small()
                    .on_click(move |_, window, _| {
                        crate::mutes::restore(&data, &entry);
                        window.refresh();
                    }),
            )
    });
    div().flex().flex_col().gap_1().w_full().children(rows).into_any_element()
}

pub(super) fn pages(cx: &App) -> Vec<PageSpec> {
    let font = crate::backend::Backend::appearance(cx).map(|a| a.ui_font_family).unwrap_or_default();
    let fonts = super::font_families(cx, &[crate::theme::UI_FONT, &font]);
    vec![
        PageSpec::new("appearance.language", groups::APPEARANCE, "Language and Region")
            .order(1)
            .keywords(&["locale", "language", "region", "English", "Русский", "Язык"])
            .section(Section::plain(vec![Opt::select(
                "appearance.locale",
                "Interface language",
                &[("en", "English"), ("ru", "Русский")],
            )])),
        PageSpec::new("appearance", groups::APPEARANCE, "Appearance")
            .order(0)
            .keywords(&["look and feel", "ui", "theme"])
            .section(Section::plain(vec![
                Opt::select("appearance.theme", "Theme", THEMES),
                #[cfg(target_os = "linux")]
                Opt::select(
                    "appearance.renderingMode",
                    "Software rendering",
                    &[("auto", "Automatic"), ("standard", "Standard"), ("economy", "Economy")],
                )
                .hint("Restart the IDE to apply. Automatic reduces CPU use on small virtual machines."),
                Opt::toggle("appearance.syncWithOs", "Sync with OS")
                    .hint("Follow the light or dark mode of the system with the themes below."),
                Opt::select("appearance.preferredLightTheme", "Preferred light theme", THEMES),
                Opt::select("appearance.preferredDarkTheme", "Preferred dark theme", THEMES),
                Opt::toggle("appearance.useCustomFont", "Use custom font")
                    .hint("Use the UI font family and size below instead of the theme's."),
                Opt::select_owned("appearance.uiFontFamily", "UI font", fonts),
                Opt::float(
                    "appearance.uiFontSize",
                    "UI font size",
                    f64::from(*crate::theme::UI_FONT_SIZES.start()),
                    f64::from(*crate::theme::UI_FONT_SIZES.end()),
                    1.,
                ),
            ]))
            .section(Section::new(
                "Accessibility",
                vec![
                    Opt::int(
                        "appearance.zoom",
                        "Zoom",
                        i64::from(crate::theme::MIN_ZOOM),
                        i64::from(crate::theme::MAX_ZOOM),
                    )
                    .hint("The whole IDE, in percent (View › Zoom IDE)."),
                ],
            ))
            .section(Section::new(
                "UI Options",
                vec![
                    Opt::toggle("appearance.compactMode", "Compact mode")
                        .hint("Lower rows, tabs and toolbars to fit more on the screen."),
                    Opt::toggle("appearance.showMainToolbar", "Show main toolbar"),
                    Opt::custom("Main toolbar layout", &["customize main toolbar", "toolbar"], |draft, _, _, cx| {
                        let custom = !draft.read(cx).get("appearance.mainToolbar", PageScope::Global).is_null();
                        let draft = draft.clone();
                        div()
                            .child(
                                Button::new("settings-toolbar-reset")
                                    .label(crate::locale::text("Restore Default Toolbar"))
                                    .small()
                                    .ghost()
                                    .disabled(!custom)
                                    .on_click(move |_, _, cx| {
                                        draft.update(cx, |d: &mut Draft, cx| {
                                            d.set("appearance.mainToolbar", Json::Null, PageScope::Global, cx)
                                        })
                                    }),
                            )
                            .into_any_element()
                    }),
                    Opt::toggle("appearance.showStatusBar", "Show status bar"),
                    Opt::toggle("appearance.projectColorsInToolbar", "Use project colors in main toolbar"),
                    Opt::int("appearance.projectColorStrength", "Project color strength (%)", 10, 70),
                    Opt::toggle("appearance.projectColorFullWidth", "Use full-width project color")
                        .hint("Keep the color even across the toolbar instead of fading it out from the left."),
                    Opt::toggle("appearance.treeStickyScroll", "Show sticky folders while scrolling")
                        .hint("Folders that contain the top row stay pinned in the Project view."),
                    Opt::int("appearance.treeStickyScrollMaxRows", "Maximum number of sticky folders", 1, 20),
                ],
            ))
            .section(Section::new(
                "Background Image",
                vec![
                    Opt::custom("This project only", &["project background"], |draft, _, _, cx| {
                        let (here, available) = (draft.read(cx).background_here(), draft.read(cx).has_project());
                        let draft = draft.clone();
                        Checkbox::new("settings-background-project")
                            .checked(here)
                            .disabled(!available)
                            .on_click(move |on, _, cx| draft.update(cx, |d, cx| d.set_background_here(*on, cx)))
                            .into_any_element()
                    }),
                    Opt::text("appearance.backgroundImage.path", "Image")
                        .hint("Empty shows the image of the theme, if it has one."),
                    Opt::int("appearance.backgroundImage.opacity", "Opacity (%)", 0, 100),
                    Opt::select("appearance.backgroundImage.fill", "Placement", FILLS),
                    Opt::select("appearance.backgroundImage.anchor", "Position", ANCHORS),
                ],
            )),
        PageSpec::new("notifications", groups::APPEARANCE, "Notifications")
            .order(15)
            .keywords(&["don't show again", "muted", "balloon"])
            .section(Section::new(
                "Notifications that are not shown again",
                vec![Opt::custom("Hidden notifications", &["restore"], muted)],
            )),
        PageSpec::new("general", groups::APPEARANCE, "System Settings")
            .order(10)
            .keywords(&["local history", "history", "recent projects", "limit", "welcome"])
            .section(Section::new(
                "Project",
                vec![
                    Opt::int("general.recentProjectsLimit", "Keep recent projects", 0, 200)
                        .hint("0 keeps the default of 30. Projects in a group always stay."),
                ],
            ))
            .section(Section::new(
                "Local History",
                vec![
                    Opt::int("files.localHistoryDays", "Keep local history for (days)", 1, 365),
                    Opt::int("files.localHistoryMaxMb", "Maximum local history size per project (MB)", 1, 10_000),
                ],
            )),
    ]
}
