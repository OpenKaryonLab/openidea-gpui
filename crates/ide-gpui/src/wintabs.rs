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

/// Opens a project of the Dock menu, or brings its window to the front.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = window, no_json)]
pub struct OpenRecentProject {
    pub path: std::path::PathBuf,
}

/// The menu of the app's Dock icon (macOS): New Window and the recent projects that still exist.
pub fn dock_menu(recent: &[ide_workspace::RecentProject]) -> Vec<MenuItem> {
    let mut items = vec![MenuItem::action(crate::locale::text("New Window"), crate::workspace::NewWindow)];
    let there = recent.iter().filter(|r| !r.missing).take(DOCK_PROJECTS);
    let mut projects: Vec<_> =
        there.map(|r| MenuItem::action(r.name.clone(), OpenRecentProject { path: r.path.to_path_buf() })).collect();
    if !projects.is_empty() {
        items.push(MenuItem::separator());
        items.append(&mut projects);
    }
    items
}

const DOCK_PROJECTS: usize = 10;

/// Builds the Dock menu again, after the recent projects changed. Other systems have no Dock.
pub fn update_dock(recent: &ide_workspace::RecentProjects, cx: &App) {
    if cfg!(target_os = "macos") {
        cx.set_dock_menu(dock_menu(&recent.list()));
    }
}

/// The Dock menu's items also run while no window of the app has the focus.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &crate::workspace::NewWindow, cx| {
        crate::workspace::Workspace::open_new(None, cx);
    });
    cx.on_action(|open: &OpenRecentProject, cx| crate::commands::open_forwarded(vec![open.path.clone()], cx));
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn the_dock_menu_lists_the_projects_that_still_exist() {
        let project = |name: &str, missing| ide_workspace::RecentProject {
            path: std::path::PathBuf::from("/p").join(name).into(),
            name: name.into(),
            opened_at_ms: 0.,
            branch: None,
            missing,
        };
        let names: Vec<_> = dock_menu(&[project("a", false), project("gone", true), project("b", false)])
            .iter()
            .filter_map(|i| if let MenuItem::Action { name, .. } = i { Some(name.to_string()) } else { None })
            .collect();
        assert_eq!(names, ["New Window", "a", "b"]);
        assert_eq!(dock_menu(&[]).len(), 1);
    }
}
