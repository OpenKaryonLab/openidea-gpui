//! The tab strip: right-click menu, groups through the menu, and the overflow list.

use gpui_kit::{
    AppContext as _, Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, WindowOptions,
};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::workspace::Workspace;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Rig {
    ws: Entity<Workspace>,
    cx: VisualTestContext,
    project: PathBuf,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Rig) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.cx.executor().advance_clock(Duration::from_millis(100));
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn open(&mut self, name: &str) {
        let file = self.project.join(name);
        self.cx.update(|window, cx| self.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        self.until("the file", |r| r.active_name().as_deref() == Some(name));
    }

    fn active_name(&self) -> Option<String> {
        self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).name()))
    }

    fn tabs(&self) -> usize {
        self.ws.read_with(&self.cx, |w, cx| w.editors().read(cx).tabs().len())
    }

    fn groups(&self) -> usize {
        self.ws.read_with(&self.cx, |w, cx| w.editors().read(cx).group_count())
    }

    fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
        self.cx.run_until_parked();
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no element {selector}"))
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.bounds(selector).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
    }

    fn right_click(&mut self, selector: &'static str) {
        let at = self.bounds(selector).center();
        self.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        self.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        self.cx.run_until_parked();
    }
}

fn rig(cx: &mut TestAppContext, names: &[String]) -> Rig {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    for name in names {
        std::fs::write(project.join(name), format!("{name}\n")).unwrap();
    }
    let project = dunce::canonicalize(&project).unwrap();
    let (start, base) = (project.clone(), dir.path().to_path_buf());
    ide_gpui::trust::record_restricted(&Dirs::under(&base).data, &project);
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    let mut rig = Rig { ws, cx: VisualTestContext::from_window(handle, cx), project, _dir: dir };
    rig.until("the project", |r| r.ws.read_with(&r.cx, |w, _| w.project().is_some()));
    rig
}

fn names(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("file-number-{i:02}.txt")).collect()
}

#[gpui_kit::test]
fn the_tab_menu_closes_neighbours_and_splits(cx: &mut TestAppContext) {
    let all = names(4);
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    rig.right_click("tab-1");
    rig.click("tab-menu-5");
    assert_eq!(rig.tabs(), 2, "Close Tabs to the Right kept the first two");
    rig.right_click("tab-0");
    assert!(rig.cx.debug_bounds("tab-menu-4").is_some());
    rig.click("tab-menu-9");
    assert_eq!(rig.groups(), 2, "Split Right");
    assert_eq!(rig.tabs(), 2);
    rig.right_click("tab-1-0");
    rig.click("tab-menu-1");
    assert_eq!(rig.tabs(), 2, "the second group has a single tab, so there is nothing to close");
}

#[gpui_kit::test]
fn the_overflow_list_switches_to_a_hidden_tab(cx: &mut TestAppContext) {
    let all = names(40);
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    rig.open(&all[0]);
    rig.click("tabs-more-0");
    rig.click("tabs-menu-103");
    assert_eq!(rig.active_name().as_deref(), Some("file-number-03.txt"));
}

#[gpui_kit::test]
fn a_view_opened_in_a_full_strip_is_scrolled_to(cx: &mut TestAppContext) {
    let all = names(40);
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    rig.open(&all[0]);
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| {
        editors.update(cx, |e, cx| e.open_extra("view", "View", "info", |cx| cx.new(|_| gpui_kit::Empty).into(), cx));
    });
    for _ in 0..3 {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    }
    let tab = rig.cx.debug_bounds("extra-tab-view").expect("the new tab");
    let more = rig.cx.debug_bounds("tabs-more-0").expect("the strip overflows");
    assert!(tab.right() <= more.left() + gpui_kit::px(1.), "{tab:?} ends before the overflow button {more:?}");
}

fn order(rig: &Rig) -> Vec<String> {
    let paths = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).group_paths(cx));
    paths[0].iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
}

#[gpui_kit::test]
fn a_pinned_tab_moves_first_and_survives_close_others_and_a_closed_tab_comes_back(cx: &mut TestAppContext) {
    let all = names(4);
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    rig.right_click("tab-2");
    rig.click("tab-menu-19");
    assert_eq!(order(&rig)[0], all[2]);
    rig.right_click("tab-3");
    assert!(rig.cx.debug_bounds("tab-menu-20").is_some(), "Close All but Pinned is offered");
    rig.click("tab-menu-1");
    assert_eq!(order(&rig), [all[2].clone(), all[3].clone()]);

    rig.right_click("tab-1");
    rig.click("tab-menu-0");
    assert_eq!(order(&rig), [all[2].clone()]);
    rig.cx.dispatch_action(ide_gpui::workspace::ReopenClosedTab);
    rig.until("the closed tab", |r| order(r).len() == 2);
    assert_eq!(rig.active_name().as_deref(), Some(all[3].as_str()));
}

#[gpui_kit::test]
fn typing_in_the_tab_list_jumps_to_a_tab_and_enter_opens_it(cx: &mut TestAppContext) {
    let mut all = names(40);
    all.push("zebra.txt".into());
    let mut rig = rig(cx, &all);
    rig.open("zebra.txt");
    for n in &all[..40] {
        rig.open(n);
    }
    rig.click("tabs-more-0");
    rig.cx.simulate_keystrokes("z");
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(rig.active_name().as_deref(), Some("zebra.txt"));
    assert!(rig.cx.debug_bounds("tabs-menu-0").is_none(), "Enter closed the list");
}

#[gpui_kit::test]
fn the_tab_list_marks_the_open_tab_once_and_keeps_the_typed_match_in_view(cx: &mut TestAppContext) {
    let mut all = names(40);
    all.push("zebra.txt".into());
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    rig.open(&all[1]);
    rig.click("tabs-more-0");
    assert!(rig.cx.debug_bounds("tabs-menu-101-check").is_some(), "the open tab is checked");
    assert!(rig.cx.debug_bounds("tabs-menu-102-check").is_none(), "only the open tab is checked");
    rig.cx.simulate_keystrokes("z");
    let row = rig.bounds("tabs-menu-140");
    let window = rig.cx.update(|window, _| window.bounds());
    assert!(row.bottom() <= window.size.height, "the match at {row:?} is scrolled into the window {window:?}");
}

#[gpui_kit::test]
fn the_tab_list_opens_with_the_open_tab_in_view_each_time(cx: &mut TestAppContext) {
    let all = names(40);
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    let height = rig.cx.update(|window, _| window.bounds().size.height);
    for open_tab in [38, 2, 38] {
        rig.open(&all[open_tab]);
        rig.click("tabs-more-0");
        let row = rig.bounds(if open_tab == 2 { "tabs-menu-102" } else { "tabs-menu-138" });
        assert!(row.top() >= gpui_kit::px(0.) && row.bottom() <= height, "tab {open_tab} at {row:?} is in the window");
        rig.cx.simulate_keystrokes("escape");
        rig.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn the_empty_editor_lists_six_hints_and_the_strip_has_split_and_menu_buttons(cx: &mut TestAppContext) {
    let all = names(1);
    let mut rig = rig(cx, &all);
    for i in [0, 2, 3, 4, 5] {
        let selector: &'static str = Box::leak(format!("empty-hint-{i}").into_boxed_str());
        assert!(rig.cx.debug_bounds(selector).is_some(), "hint {i}");
    }
    assert!(rig.cx.debug_bounds("empty-hint-1").is_none(), "the Project window is shown");
    assert!(rig.cx.debug_bounds("tab-split-0").is_none(), "no tab, no buttons");
    rig.open(&all[0]);
    rig.click("tab-actions-0");
    assert!(rig.cx.debug_bounds("tab-menu-4").is_some(), "the tab menu opened");
    rig.cx.simulate_keystrokes("escape");
    rig.click("tab-split-0");
    assert_eq!(rig.groups(), 2);
}

#[gpui_kit::test]
fn the_empty_editor_hints_run_their_actions_and_a_dropped_file_opens(cx: &mut TestAppContext) {
    let all = names(1);
    let mut rig = rig(cx, &all);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.click("empty-hint-3");
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).is_open()), "Recent Files");
    rig.cx.simulate_keystrokes("escape");
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).is_open()), "Escape closes it");
    rig.ws.update(&mut rig.cx, |w, cx| w.toggle_tool(ide_gpui::workspace::ToolId::Project, cx));
    rig.click("empty-hint-1");
    assert!(rig.cx.debug_bounds("empty-hint-1").is_none(), "Project opened its window and left the list");
    let at = rig.bounds("empty-hint-0").center();
    let paths = gpui_kit::ExternalPaths(std::iter::once(rig.project.join(&all[0])).collect());
    rig.cx.simulate_event(gpui_kit::FileDropEvent::Entered { position: at, paths });
    rig.cx.simulate_event(gpui_kit::FileDropEvent::Submit { position: at });
    rig.cx.run_until_parked();
    rig.until("the dropped file", |r| r.active_name().as_deref() == Some(&all[0]));
}

#[gpui_kit::test]
fn the_tab_menu_opens_the_file_in_a_new_window_and_reopens_a_closed_tab(cx: &mut TestAppContext) {
    let all = names(2);
    let mut rig = rig(cx, &all);
    rig.open(&all[0]);
    rig.open(&all[1]);
    rig.right_click("tab-1");
    assert!(rig.cx.debug_bounds("tab-menu-30").is_none(), "File Color is a submenu");
    rig.click("tab-menu-22");
    assert_eq!(rig.tabs(), 1, "the tab left this window");
    rig.until("a second window", |r| r.cx.update(|_, cx| cx.windows().len()) >= 2);
    rig.right_click("tab-0");
    rig.click("tab-menu-23");
    rig.until("the closed tab is back", |r| r.tabs() == 2);
}

#[gpui_kit::test]
fn a_file_of_the_open_project_opens_in_the_new_window_and_a_modified_tab_cannot_go(cx: &mut TestAppContext) {
    let all = names(2);
    let mut rig = rig(cx, &all);
    rig.open(&all[0]);
    rig.open(&all[1]);
    // The session on disk lists both tabs: the new window does not bring them back.
    rig.ws.update(&mut rig.cx, |w, cx| w.save_session(cx));
    rig.right_click("tab-1");
    rig.click("tab-menu-22");
    rig.until("a second window", |r| r.cx.update(|_, cx| cx.windows().len()) >= 2);
    let other = rig.cx.update(|_, cx| Workspace::last_opened(cx)).expect("the new workspace");
    let paths = |r: &mut Rig| {
        r.cx.update(|_, cx| other.read_with(cx, |w, cx| w.editors().read(cx).group_paths(cx))).unwrap().concat()
    };
    let moved = rig.project.join(&all[1]);
    rig.until("its tab", |r| paths(r).contains(&moved));
    // Tabs of a saved session would follow.
    let settled = Instant::now() + Duration::from_millis(500);
    rig.until("the window to settle", |_| Instant::now() > settled);
    assert_eq!(paths(&mut rig), [moved], "only the file it was opened for");
    assert_eq!(rig.tabs(), 1, "the tab did not come back in the first window");
    let saved = |r: &Rig| {
        let data = r.ws.read_with(&r.cx, |w, _| w.backend().dirs.data.clone());
        serde_json::to_string(&ide_gpui::session::load(&data, &r.project).unwrap()).unwrap()
    };
    rig.ws.update(&mut rig.cx, |w, cx| w.save_session(cx));
    rig.cx.update(|_, cx| other.update(cx, |w, cx| w.save_session(cx))).unwrap();
    assert!(saved(&rig).contains(&all[0]) && !saved(&rig).contains(&all[1]), "the saved tabs are the first window's");

    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x".to_owned(), window, cx)));
    rig.until("the edit", |r| view.read_with(&r.cx, |v, _| v.is_dirty()));
    rig.right_click("tab-0");
    assert!(rig.cx.debug_bounds("tab-menu-0").is_some(), "the tab menu is open");
    assert!(rig.cx.debug_bounds("tab-menu-22").is_none(), "a modified tab has no Open in New Window");
}

#[gpui_kit::test]
fn the_empty_editor_hints_find_their_shortcuts_with_nothing_focused(cx: &mut TestAppContext) {
    let all = names(1);
    let mut rig = rig(cx, &all);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    let label = |rig: &mut Rig, action: &dyn gpui_kit::Action| {
        rig.cx.update(|window, _| ide_gpui::ctxmenu::shortcut(window, action, None))
    };
    let (recent, nav, open_file) =
        if cfg!(target_os = "macos") { ("⌘E", "⌘↑", "⇧⌘O") } else { ("Ctrl+E", "Alt+Home", "Ctrl+Shift+N") };
    assert_eq!(label(&mut rig, &ide_gpui::quick::RecentFiles).as_deref(), Some(recent));
    assert_eq!(label(&mut rig, &ide_gpui::quick::NavigationBar).as_deref(), Some(nav));
    assert_eq!(label(&mut rig, &ide_gpui::quick::OpenFile).as_deref(), Some(open_file));
}

fn area<R>(
    rig: &mut Rig,
    f: impl FnOnce(
        &mut ide_gpui::editor::EditorArea,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<ide_gpui::editor::EditorArea>,
    ) -> R,
) -> R {
    rig.cx.update(|window, cx| {
        let editors = rig.ws.read(cx).editors().clone();
        editors.update(cx, |a, cx| f(a, window, cx))
    })
}

fn names_of(rig: &Rig) -> Vec<Vec<String>> {
    let paths = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).group_paths(cx));
    paths.iter().map(|g| g.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()).collect()
}

#[gpui_kit::test]
fn dragging_a_tab_reorders_it_moves_it_to_another_group_or_splits_at_an_edge(cx: &mut TestAppContext) {
    let all = names(4);
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    let g = area(&mut rig, |a, _, _| a.group_ids()[0]);
    area(&mut rig, |a, _, cx| a.move_tab(g, 0, g, 3, cx));
    assert_eq!(names_of(&rig)[0], [all[1].clone(), all[2].clone(), all[0].clone(), all[3].clone()]);
    area(&mut rig, |a, _, cx| a.move_tab(g, 3, g, 0, cx));
    assert_eq!(names_of(&rig)[0], [all[3].clone(), all[1].clone(), all[2].clone(), all[0].clone()]);
    area(&mut rig, |a, _, cx| a.move_tab(g, 1, g, usize::MAX, cx));
    assert_eq!(names_of(&rig)[0], [all[3].clone(), all[2].clone(), all[0].clone(), all[1].clone()]);

    area(&mut rig, |a, _, cx| a.split_tab(g, 1, g, ide_gpui::groups::Dir::Row, true, cx));
    assert_eq!(rig.groups(), 2);
    assert_eq!(names_of(&rig), [vec![all[2].clone()], vec![all[3].clone(), all[0].clone(), all[1].clone()]]);

    let ids = area(&mut rig, |a, _, _| a.group_ids());
    area(&mut rig, |a, _, cx| a.move_tab(ids[1], 2, ids[0], 0, cx));
    assert_eq!(names_of(&rig), [vec![all[1].clone(), all[2].clone()], vec![all[3].clone(), all[0].clone()]]);
    area(&mut rig, |a, _, cx| a.move_tab(ids[0], 0, ids[1], 5, cx));
    area(&mut rig, |a, _, cx| a.move_tab(ids[0], 0, ids[1], 0, cx));
    assert_eq!(rig.groups(), 1, "the emptied group went away");
    assert_eq!(names_of(&rig)[0].len(), 4);
}

#[gpui_kit::test]
fn a_pinned_tab_keeps_its_place_in_front_when_dragged(cx: &mut TestAppContext) {
    let all = names(3);
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    rig.right_click("tab-2");
    rig.click("tab-menu-19");
    assert_eq!(order(&rig)[0], all[2]);
    let g = area(&mut rig, |a, _, _| a.group_ids()[0]);
    area(&mut rig, |a, _, cx| a.move_tab(g, 0, g, 3, cx));
    assert_eq!(order(&rig)[0], all[2], "the pinned tab cannot pass the others");
    area(&mut rig, |a, _, cx| a.move_tab(g, 2, g, 0, cx));
    assert_eq!(order(&rig)[0], all[2], "nor can another tab go in front of it");
}

#[gpui_kit::test]
fn a_preview_tab_is_replaced_by_the_next_preview_and_becomes_normal_on_open_or_pin(cx: &mut TestAppContext) {
    let all = names(4);
    let mut rig = rig(cx, &all);
    let preview = |rig: &mut Rig, n: &String| {
        let file = rig.project.join(n);
        area(rig, |a, window, cx| a.open_preview(file, window, cx));
        rig.until("the preview", |r| r.active_name().as_deref() == Some(n.as_str()));
    };
    let shown = |rig: &Rig| {
        rig.ws.read_with(&rig.cx, |w, cx| {
            w.editors().read(cx).preview_path(cx).map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        })
    };
    preview(&mut rig, &all[0]);
    assert_eq!(shown(&rig).as_deref(), Some(all[0].as_str()));
    preview(&mut rig, &all[1]);
    rig.until("the first preview closed", |r| r.tabs() == 1);
    assert_eq!(shown(&rig).as_deref(), Some(all[1].as_str()));

    preview(&mut rig, &all[1]);
    assert_eq!(rig.tabs(), 1, "the same file again keeps the preview");
    assert_eq!(shown(&rig).as_deref(), Some(all[1].as_str()));

    rig.open(&all[1]);
    assert_eq!(shown(&rig), None, "a normal open makes it a normal tab");
    preview(&mut rig, &all[2]);
    assert_eq!(rig.tabs(), 2);
    rig.right_click("tab-1");
    rig.click("tab-menu-19");
    assert_eq!(shown(&rig), None, "pinning makes it a normal tab");
    preview(&mut rig, &all[3]);
    assert_eq!(rig.tabs(), 3, "the pinned tab stayed");
}

#[gpui_kit::test]
fn a_normal_open_right_after_a_preview_open_of_a_file_not_yet_loaded_stays_a_normal_tab(cx: &mut TestAppContext) {
    let all = names(2);
    let mut rig = rig(cx, &all);
    let file = rig.project.join(&all[0]);
    area(&mut rig, |a, window, cx| {
        a.open_preview(file.clone(), window, cx);
        a.open(file, None, window, cx);
    });
    rig.until("the tab", |r| r.tabs() == 1);
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).preview_path(cx)).is_none());
}

#[gpui_kit::test]
fn editing_a_preview_tab_makes_it_a_normal_tab(cx: &mut TestAppContext) {
    let all = names(1);
    let mut rig = rig(cx, &all);
    let file = rig.project.join(&all[0]);
    area(&mut rig, |a, window, cx| a.open_preview(file, window, cx));
    rig.until("the preview", |r| r.active_name().as_deref() == Some(all[0].as_str()));
    let shown = |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).preview_path(cx));
    assert!(shown(&rig).is_some());
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).active().unwrap().clone());
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.request_focus(cx)));
    rig.cx.simulate_input("x");
    rig.until("the edit", |r| shown(r).is_none());
}

#[gpui_kit::test]
fn a_file_deleted_on_disk_closes_its_unmodified_tab(cx: &mut TestAppContext) {
    let all = names(2);
    let mut rig = rig(cx, &all);
    rig.open(&all[0]);
    rig.open(&all[1]);
    let gone = rig.project.join(&all[0]);
    std::fs::remove_file(&gone).unwrap();
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = ide_core::IdeEvent::FsChanged {
        created: vec![],
        modified: vec![],
        removed: vec![gone.into()],
        ignore_rules: vec![],
    };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(event))));
    rig.until("the tab of the deleted file closed", |r| r.tabs() == 1);
    assert_eq!(rig.active_name().as_deref(), Some(all[1].as_str()));
}

/// A build folder is outside the watched files: only the folder is reported.
#[gpui_kit::test]
fn a_file_deleted_in_an_ignored_folder_closes_its_unmodified_tab(cx: &mut TestAppContext) {
    let all = names(2);
    let mut rig = rig(cx, &all);
    rig.open(&all[0]);
    rig.open(&all[1]);
    let report = |rig: &mut Rig| {
        let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
        let event = ide_core::IdeEvent::ExcludedDirsChanged { dirs: vec![rig.project.clone().into()] };
        rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(event))));
        rig.cx.run_until_parked();
    };
    report(&mut rig);
    assert_eq!(rig.tabs(), 2, "both files are still there");
    std::fs::remove_file(rig.project.join(&all[0])).unwrap();
    report(&mut rig);
    rig.until("the tab of the deleted file closed", |r| r.tabs() == 1);
    assert_eq!(rig.active_name().as_deref(), Some(all[1].as_str()));
}

fn fs_removed(rig: &mut Rig, created: &[&PathBuf], removed: &[&PathBuf]) {
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let list = |v: &[&PathBuf]| v.iter().map(|p| (*p).clone().into()).collect::<Vec<_>>();
    let event = ide_core::IdeEvent::FsChanged {
        created: list(created),
        modified: vec![],
        removed: list(removed),
        ignore_rules: vec![],
    };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn deleted_files_keep_dirty_tabs_and_recreated_ones_keep_theirs(cx: &mut TestAppContext) {
    let all = names(3);
    let mut rig = rig(cx, &all);
    std::fs::create_dir_all(rig.project.join("d")).unwrap();
    std::fs::write(rig.project.join("d/kept.txt"), "k\n").unwrap();
    std::fs::write(rig.project.join("d/lost.txt"), "l\n").unwrap();
    for name in [&all[0], &all[1], &all[2], &"d/kept.txt".to_owned(), &"d/lost.txt".to_owned()] {
        let file = rig.project.join(name);
        let n = rig.tabs();
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        rig.until("the tab", |r| r.tabs() == n + 1);
    }
    let view = |rig: &Rig, i: usize| rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs()[i].clone());

    let dirty = view(&rig, 0);
    let state = dirty.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x".to_owned(), window, cx)));
    rig.until("the edit", |r| dirty.read_with(&r.cx, |v, _| v.is_dirty()));
    let gone = rig.project.join(&all[0]);
    std::fs::remove_file(&gone).unwrap();
    fs_removed(&mut rig, &[], &[&gone]);
    assert_eq!(rig.tabs(), 5, "the modified tab stays");
    let doc = dirty.read_with(&rig.cx, |v, _| v.doc);
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let conflict = ide_core::IdeEvent::DocDiskConflict { doc, path: gone.display().to_string(), deleted: true };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(conflict))));
    rig.until("the deleted on disk bar", |r| dirty.read_with(&r.cx, |v, _| v.conflict == Some(true)));
    assert_eq!(rig.tabs(), 5);

    let again = rig.project.join(&all[1]);
    fs_removed(&mut rig, &[&again], &[&again]);
    assert_eq!(rig.tabs(), 5, "removed and created in one batch keeps the tab");

    let dir = rig.project.join("d");
    std::fs::remove_file(dir.join("lost.txt")).unwrap();
    fs_removed(&mut rig, &[&dir], &[&dir]);
    assert_eq!(rig.tabs(), 4, "the missing file's tab closed on this event, without one for the file itself");
    let names: Vec<String> = (0..4).map(|i| view(&rig, i).read_with(&rig.cx, |v, _| v.name())).collect();
    assert!(names.contains(&"kept.txt".to_owned()) && !names.contains(&"lost.txt".to_owned()), "{names:?}");
}

/// Another program made an open file read-only, then writable again: the editor follows without a reload.
#[gpui_kit::test]
fn an_open_file_follows_the_write_permission_of_the_file(cx: &mut TestAppContext) {
    let all = names(1);
    let mut rig = rig(cx, &all);
    rig.open(&all[0]);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs()[0].clone());
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    assert!(!view.read_with(&rig.cx, |v, _| v.read_only));
    for read_only in [true, false] {
        let event = ide_core::IdeEvent::DocReadOnly { doc, read_only };
        rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(event))));
        rig.until("the editor to follow", |r| view.read_with(&r.cx, |v, _| v.read_only == read_only));
    }
}

#[gpui_kit::test]
fn the_empty_editor_keeps_its_first_hints_in_a_short_window(cx: &mut TestAppContext) {
    let all = names(1);
    let mut rig = rig(cx, &all);
    rig.cx.simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(330.)));
    rig.cx.run_until_parked();
    let first = rig.bounds("empty-hint-0");
    let height = rig.cx.update(|window, _| window.bounds().size.height);
    let area = rig.bounds("empty-editor");
    assert!(first.bottom() <= height, "the first hint {first:?} fits in {height:?}");
    assert!(
        first.top() >= area.top() && first.bottom() <= area.bottom(),
        "the first hint {first:?} is inside {area:?}"
    );
}

#[gpui_kit::test]
fn a_tab_dragged_slowly_with_the_mouse_onto_another_lands_before_it(cx: &mut TestAppContext) {
    let all = names(3);
    let mut rig = rig(cx, &all);
    for n in &all {
        rig.open(n);
    }
    let from = rig.bounds("tab-2").center();
    let onto = rig.bounds("tab-0");
    let to = gpui_kit::point(onto.origin.x + onto.size.width / 4., onto.center().y);
    rig.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for step in 1..=10 {
        let f = step as f32 / 10.;
        let at = gpui_kit::point(from.x + (to.x - from.x) * f, from.y);
        rig.cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        rig.cx.run_until_parked();
    }
    rig.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(names_of(&rig)[0], [all[2].clone(), all[0].clone(), all[1].clone()]);
    assert_eq!(rig.tabs(), 3);
}

#[gpui_kit::test]
fn named_context_restores_split_caret_and_keeps_unsaved_tab(cx: &mut TestAppContext) {
    let files = names(3);
    let mut rig = rig(cx, &files);
    rig.open(&files[0]);
    rig.open(&files[1]);
    let before = area(&mut rig, |a, _, cx| {
        a.split(ide_gpui::groups::Dir::Row, true, cx);
        let view = a.active().unwrap().clone();
        view.update(cx, |v, cx| v.set_view_state(ide_gpui::session::View { anchor: 1, head: 3, top_line: 0 }, cx));
        a.snapshot(cx).unwrap()
    });
    assert_eq!(rig.groups(), 2);
    let active = rig.active_name().unwrap();
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.save_context(window, cx));
        let overlay = rig.ws.read(cx).overlay().clone();
        let input = overlay.read(cx).input().unwrap().clone();
        input.update(cx, |i, cx| i.set_value("review", window, cx));
        overlay.update(cx, |o, cx| o.choose("Save", window, cx));
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.close_all_tabs(window, cx)));
    rig.open(&files[2]);
    let dirty = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = dirty.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("unsaved", window, cx)));
    rig.until("the edit", |r| dirty.read_with(&r.cx, |v, _| v.is_dirty()));
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.pick_context(false, window, cx));
        let quick = rig.ws.read(cx).quick().clone();
        assert_eq!(quick.read(cx).items()[0].label, "review");
        quick.update(cx, |q, cx| q.choose(0, window, cx));
    });
    rig.until("the layout", |r| r.tabs() == 3 && r.groups() == 2 && r.active_name().as_ref() == Some(&active));
    let after = area(&mut rig, |a, _, cx| a.snapshot(cx).unwrap());
    for (path, view) in &before.files {
        assert_eq!(after.files[path].head, view.head);
        assert_eq!(after.files[path].anchor, view.anchor);
    }
    assert!(dirty.read_with(&rig.cx, |v, _| v.is_dirty()));
    assert!(!std::fs::read_to_string(rig.project.join(&files[2])).unwrap().contains("unsaved"));

    // The next manual tab switch must still respect the user's Save on tab switch preference.
    rig.open(&files[2]);
    rig.open(&files[0]);
    rig.until("the manual tab switch to save", |r| !dirty.read_with(&r.cx, |v, _| v.is_dirty()));
    assert!(std::fs::read_to_string(rig.project.join(&files[2])).unwrap().contains("unsaved"));
}
