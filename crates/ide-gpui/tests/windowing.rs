//! The window title, project window switching, toggling and maximizing tool windows, Rename Project.
mod common;

use common::{Rig, rig};
use gpui_kit::{Action, Focusable as _, TestAppContext};
use ide_gpui::git::RepoState;
use ide_gpui::menus::RenameProject;
use ide_gpui::wintabs::*;
use ide_gpui::workspace::{NextTab, PrevTab, ToolId};
use std::path::Path;
use std::process::Command;

fn dispatch(rig: &mut Rig, action: impl Action) {
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(action), cx));
    rig.cx.run_until_parked();
}

fn shown(rig: &Rig) -> Vec<ToolId> {
    rig.ws.read_with(&rig.cx, |w, _| w.shown_tools())
}

fn show(rig: &mut Rig, tool: ToolId) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(tool, window, cx)));
    rig.cx.run_until_parked();
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[gpui_kit::test]
fn a_side_hides_its_tool_windows_and_brings_them_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    show(&mut rig, ToolId::Structure);
    show(&mut rig, ToolId::Problems);
    assert_eq!(shown(&rig), [ToolId::Project, ToolId::Structure, ToolId::Problems]);

    dispatch(&mut rig, ToggleLeftToolWindows);
    assert_eq!(shown(&rig), [ToolId::Problems]);
    dispatch(&mut rig, ToggleLeftToolWindows);
    assert_eq!(shown(&rig), [ToolId::Project, ToolId::Structure, ToolId::Problems]);

    // Nothing was hidden at the bottom: its first window with a stripe button opens.
    dispatch(&mut rig, ToggleBottomToolWindows);
    dispatch(&mut rig, ToggleBottomToolWindows);
    assert!(shown(&rig).contains(&ToolId::Problems));
    dispatch(&mut rig, HideAllToolWindows);
    assert!(shown(&rig).is_empty());
    dispatch(&mut rig, HideAllToolWindows);
    assert_eq!(shown(&rig), [ToolId::Project, ToolId::Structure, ToolId::Problems]);
}

#[gpui_kit::test]
fn a_side_without_hidden_windows_opens_its_first_button(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    dispatch(&mut rig, ToggleBottomToolWindows);
    let open = shown(&rig);
    assert_eq!(open.len(), 2, "{open:?}");
    assert!(ToolId::PINNED.contains(&open[1]) && !open[1].is_left(), "{open:?}");
}

#[gpui_kit::test]
fn maximize_active_view_follows_the_focus_and_restores(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    show(&mut rig, ToolId::Problems);
    assert_eq!(rig.cx.update(|window, cx| rig.ws.read(cx).focused_tool(window, cx)), Some(ToolId::Problems));
    dispatch(&mut rig, MaximizeActiveView);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.maximized()), Some(ToolId::Problems));
    dispatch(&mut rig, MaximizeActiveView);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.maximized()), None);

    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let state = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.run_until_parked();
    dispatch(&mut rig, MaximizeActiveView);
    assert!(shown(&rig).is_empty());
    dispatch(&mut rig, MaximizeActiveView);
    assert_eq!(shown(&rig), [ToolId::Project, ToolId::Problems]);
    assert!(
        rig.cx.update(|window, cx| state.read(cx).focus_handle(cx).is_focused(window)),
        "the editor keeps the focus"
    );
}

#[gpui_kit::test]
fn hiding_the_focused_side_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    show(&mut rig, ToolId::Problems);
    dispatch(&mut rig, ToggleBottomToolWindows);
    // A shortcut's action still finds its handler.
    assert!(rig.cx.update(|window, cx| window.is_action_available(&ToggleBottomToolWindows, cx)));
    dispatch(&mut rig, ToggleBottomToolWindows);
    assert!(shown(&rig).contains(&ToolId::Problems));
}

#[gpui_kit::test]
fn next_tab_cycles_the_focused_find_window(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    for name in ["a.txt", "b.txt"] {
        let file = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(name)))
        });
    }
    let active = |rig: &Rig| {
        rig.ws.read_with(&rig.cx, |w, cx| {
            w.active_editor(cx).unwrap().read(cx).path.file_name().unwrap().to_string_lossy().into_owned()
        })
    };
    let search = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    show(&mut rig, ToolId::Search);
    dispatch(&mut rig, NextTab);
    assert_eq!(active(&rig), "a.txt", "without result tabs the editor's tabs move");
    search.update(&mut rig.cx, |s, cx| {
        s.open_tab();
        s.open_tab();
        cx.notify();
    });
    let live = search.read_with(&rig.cx, |s, _| s.live_tab());
    rig.cx.run_until_parked();
    show(&mut rig, ToolId::Search);
    dispatch(&mut rig, NextTab);
    assert_eq!(active(&rig), "a.txt");
    assert_ne!(search.read_with(&rig.cx, |s, _| s.live_tab()), live);
    dispatch(&mut rig, PrevTab);
    assert_eq!(search.read_with(&rig.cx, |s, _| s.live_tab()), live);
}

#[gpui_kit::test]
fn the_title_of_a_linked_worktree_names_its_branch(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let project = rig.project();
    git(&project, &["init", "-q", "-b", "main"]);
    std::fs::write(project.join("a.txt"), "a\n").unwrap();
    git(&project, &["add", "-A"]);
    git(&project, &["commit", "-q", "-m", "first"]);
    let tree = rig.dir.path().join("tree");
    git(&project, &["worktree", "add", "-q", "-b", "fix-lexer", tree.to_str().unwrap()]);
    let follow = |rig: &mut Rig, root: &Path, branch: &str| {
        let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
        rig.until("the branch", |cx| {
            git.update(cx, |g, cx| {
                g.sync(cx);
                if g.repo != RepoState::Repo || g.info.as_ref().and_then(|i| i.head.as_deref()) != Some(branch) {
                    g.refresh(cx);
                }
                g.root() == Some(root) && g.info.as_ref().is_some_and(|i| i.head.as_deref() == Some(branch))
            })
        });
    };
    let main = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    follow(&mut rig, &main, "main");
    assert_eq!(
        rig.cx.window_title().unwrap(),
        "project \u{2014} KaryoForge GPUI",
        "a main checkout keeps the plain title"
    );

    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.load_project(tree.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the worktree", |cx| ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.name == "tree")));
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    follow(&mut rig, &root, "fix-lexer");
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.window_title().unwrap(), "tree (fix-lexer) \u{2014} KaryoForge GPUI");
    git(&tree, &["checkout", "-q", "-b", "other"]);
    follow(&mut rig, &root, "other");
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.window_title().unwrap(), "tree (other) \u{2014} KaryoForge GPUI");
}

#[gpui_kit::test]
fn rename_project_names_the_window_and_the_recent_entry(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let rename = |rig: &mut Rig, name: &str| {
        dispatch(rig, RenameProject);
        let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
        let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
        rig.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(name.to_owned(), window, cx)));
        overlay.update_in(&mut rig.cx, |o, window, cx| o.choose("Rename", window, cx));
    };
    rename(&mut rig, "Billing");
    let ws = rig.ws.clone();
    rig.until("the new name", |cx| ws.read_with(cx, |w, _| w.project().unwrap().name == "Billing"));
    assert_eq!(rig.cx.window_title().unwrap(), "Billing \u{2014} KaryoForge GPUI");
    let recent = rig.ws.read_with(&rig.cx, |w, _| w.backend().recent.list());
    assert!(recent.iter().any(|r| r.name == "Billing"), "{:?}", recent.iter().map(|r| &r.name).collect::<Vec<_>>());
    rename(&mut rig, "");
    let ws = rig.ws.clone();
    rig.until("the folder name", |cx| ws.read_with(cx, |w, _| w.project().unwrap().name == "project"));
}
