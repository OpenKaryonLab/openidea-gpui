//! Window tabs (web: `WindowGroupTabs`): on macOS project windows share a tabbing identifier, so the system's
//! Window › Merge All Windows puts several projects into one tabbed window, and a tab can move out again.
//! Linux window systems have no window tabs; there these items are left out. The Window menu also holds the commands
//! that switch project windows and hide or maximize tool windows (`workspace/windowing.rs`).

use gpui_kit::*;

actions!(
    window,
    [
        MergeAllWindows,
        MoveTabToNewWindow,
        ShowAllTabs,
        NextProjectWindow,
        PreviousProjectWindow,
        ToggleLeftToolWindows,
        ToggleRightToolWindows,
        ToggleBottomToolWindows,
        HideAllToolWindows,
        MaximizeToolWindow,
        MaximizeActiveView
    ]
);

/// The identifier project windows share; `None` where the platform has no window tabs.
pub fn tabbing_identifier() -> Option<String> {
    cfg!(target_os = "macos").then(|| "openidea-project".to_owned())
}

/// The items of the Window menu.
pub fn menu_items() -> Vec<MenuItem> {
    let mut items = vec![
        MenuItem::action("Next Project Window", NextProjectWindow),
        MenuItem::action("Previous Project Window", PreviousProjectWindow),
        MenuItem::separator(),
        MenuItem::action("Hide All Tool Windows", HideAllToolWindows),
        MenuItem::action("Toggle Left Tool Windows", ToggleLeftToolWindows),
        MenuItem::action("Toggle Right Tool Windows", ToggleRightToolWindows),
        MenuItem::action("Toggle Bottom Tool Windows", ToggleBottomToolWindows),
        MenuItem::separator(),
        MenuItem::action("Maximize Tool Window", MaximizeToolWindow),
        MenuItem::action("Maximize Active View", MaximizeActiveView),
    ];
    if tabbing_identifier().is_some() {
        items.extend([
            MenuItem::separator(),
            MenuItem::action("Merge All Windows", MergeAllWindows),
            MenuItem::action("Move Tab to New Window", MoveTabToNewWindow),
            MenuItem::action("Show All Tabs", ShowAllTabs),
        ]);
    }
    items
}
