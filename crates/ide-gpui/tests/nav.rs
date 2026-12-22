//! Back and forward across files with cmd-[ and cmd-], usages popup and super method.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::TestAppContext;
use std::path::PathBuf;

fn active(rig: &Rig) -> PathBuf {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).path.clone())
}

fn open(rig: &mut Rig, name: &str) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn cmd_brackets_go_back_and_forward_across_files(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"    x\n"), ("b.fk", b"y\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    open(&mut rig, "b.fk");
    let (a, b) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    assert_eq!(active(&rig), b);

    rig.cx.simulate_keystrokes("cmd-[");
    let ws = rig.ws.clone();
    rig.until("back to a", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).unwrap().read(cx).path == a));
    rig.cx.run_until_parked();
    let text = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).text(cx));
    assert_eq!(text, "    x\n", "the key is not an outdent in the editor");

    rig.cx.simulate_keystrokes("cmd-]");
    let ws = rig.ws.clone();
    rig.until("forward to b", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).unwrap().read(cx).path == b));
    rig.cx.simulate_keystrokes("cmd-]");
    rig.cx.run_until_parked();
    assert_eq!(active(&rig), b, "nothing is left to go forward to");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_click_far_away_leaves_its_place_for_back(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, point, px};
    let text: String = (0..30).map(|i| format!("line {i}\n")).collect();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", text.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let line = |rig: &Rig| state.read_with(&rig.cx, |s, _| s.cursor_position().line);
    assert_eq!(line(&rig), 0);
    let rb = state.read_with(&rig.cx, |s, _| s.row_bounds(12)).unwrap();
    rig.cx.simulate_click(point(rb.origin.x + px(80.), rb.origin.y + rb.size.height / 2.), Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 12);
    rig.cx.simulate_keystrokes("cmd-[");
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 0, "back returns to the line the click left");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn cmd_u_goes_to_the_super_method_and_cmd_alt_f7_lists_usages(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"class Base\n  fn run()\nclass Derived < Base\n  fn run()\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let v = view.clone();
    rig.until("the outline", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        v.read_with(cx, |v, _| v.decor.outline.len() == 4)
    });
    let line = |rig: &Rig| state.read_with(&rig.cx, |s, _| s.cursor_position().line);
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_cursor_position(gpui_kit::component::input::Position::new(3, 5), window, cx);
            s.focus(window, cx);
        })
    });
    rig.cx.simulate_keystrokes("cmd-u");
    rig.until("the super method", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        state.read_with(cx, |s, _| s.cursor_position().line == 1)
    });
    assert_eq!(line(&rig), 1);

    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    rig.cx.simulate_keystrokes("cmd-alt-f7");
    rig.until("the usages", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        quick.read_with(cx, |q, _| q.is_open())
    });
    quick.read_with(&rig.cx, |q, _| {
        let items = q.items();
        assert_eq!(items[0].label, "Open in Find window");
        assert!(items[0].find.is_some());
        assert_eq!(items[1].label, "class Base", "the text of the usage's line");
        assert_eq!(items[1].detail, "a.fk:1");
    });
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_method_with_a_super_method_gets_an_up_arrow_that_leads_there(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"class Base\n  fn run()\nclass Derived < Base\n  fn run()\n")]);
    open(&mut rig, "a.fk");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    rig.until("the up arrow", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        v.read_with(cx, |v, _| v.decor.marks.nth(3, 0).is_some())
    });
    view.read_with(&rig.cx, |v, _| {
        assert!(v.decor.marks.nth(1, 0).is_none(), "the base method overrides nothing");
        match v.decor.marks.nth(3, 0).unwrap().kind {
            ide_gpui::decor::MarkKind::Overrides(places) => assert_eq!(places.len(), 1),
            other => panic!("{other:?}"),
        }
    });
}

#[gpui_kit::test]
fn the_usages_popup_shows_the_code_around_the_selected_usage(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"class Base\n  fn run()\nclass Derived < Base\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    rig.cx.simulate_keystrokes("cmd-alt-f7");
    rig.until("the usages", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        quick.read_with(cx, |q, _| q.is_open())
    });
    assert!(quick.read_with(&rig.cx, |q, _| q.preview().is_none()), "the preview is off until asked for");
    rig.cx.run_until_parked();
    let toggle = rig.cx.debug_bounds("quick-preview").expect("the Show Preview button");
    rig.cx.simulate_click(toggle.center(), gpui_kit::Modifiers::default());
    rig.cx.simulate_keystrokes("down");
    let (lines, at) = quick.read_with(&rig.cx, |q, _| q.preview().cloned()).expect("a preview");
    assert_eq!(lines[at].1, "class Base");
    assert_eq!(lines.len(), 3);
}

#[gpui_kit::test]
fn find_usages_of_a_file_lists_the_files_that_import_it(cx: &mut TestAppContext) {
    let (mut rig, _) =
        rig_fake(cx, &[("util.fkt", b"x\n"), ("main.fkt", b"import util\nuse(util)\n"), ("other.fkt", b"y\n")]);
    open(&mut rig, "util.fkt");
    let (tree, path) = (rig.ws.read_with(&rig.cx, |w, _| w.tree().clone()), rig.project().join("util.fkt"));
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.find_usages(path, window, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    rig.until("the usages", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        panel.read_with(cx, |p, _| !p.groups().is_empty())
    });
    let found: Vec<(String, u32)> = panel.read_with(&rig.cx, |p, _| {
        p.groups()
            .iter()
            .flat_map(|g| g.hits.iter().map(|h| (g.path.file_name().unwrap().to_string_lossy().into_owned(), h.line)))
            .collect()
    });
    assert_eq!(found, [("main.fkt".to_owned(), 0)], "the import line of the importing file, not the other files");
}

#[gpui_kit::test]
fn the_usages_list_filters_groups_by_file_and_previews_the_unsaved_text(cx: &mut TestAppContext) {
    use ide_gpui::quick::Item;
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"one\ntwo\n"), ("b.fk", b"red\nblue\n")]);
    open(&mut rig, "a.fk");
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.simulate_input("Z");
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    let item = |name: &str, line: u32| Item {
        label: format!("{name} {line}"),
        detail: String::new(),
        path: rig.project().join(name),
        pos: Some(ide_core::Pos::new(line, 0)),
        find: None,
        run: None,
        pinned: false,
    };
    let items = vec![item("a.fk", 0), item("a.fk", 1), item("b.fk", 1)];
    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.pick("Usages".into(), items, window, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("quick-group-0").is_some() && rig.cx.debug_bounds("quick-group-2").is_some());
    assert!(rig.cx.debug_bounds("quick-group-1").is_none(), "one header per file");
    let q = quick.clone();
    rig.cx.update(|_, cx| q.update(cx, |q, cx| q.toggle_preview(cx)));
    rig.until("the preview", |cx| quick.read_with(cx, |q, _| q.preview().is_some()));
    let (lines, at) = quick.read_with(&rig.cx, |q, _| q.preview().cloned()).unwrap();
    assert_eq!(lines[at].1, "Zone", "the open buffer, not the file on disk");
    let input = quick.read_with(&rig.cx, |q, _| q.input().clone());
    rig.cx.update(|window, cx| {
        input.update(cx, |s, cx| s.set_value("b.fk", window, cx));
        quick.update(cx, |q, cx| q.refresh(window, cx));
    });
    assert_eq!(quick.read_with(&rig.cx, |q, _| q.items().len()), 1);
}

#[gpui_kit::test]
fn references_open_without_the_find_form_and_rerun_in_place(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"class Base\n  fn run()\nclass Derived < Base\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    rig.cx.simulate_keystrokes("alt-f7");
    rig.until("the usages", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        panel.read_with(cx, |p, _| !p.groups().is_empty())
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("usages-header").is_some(), "the usages have a header");
    assert!(rig.cx.debug_bounds("search-context").is_none(), "and no Find in Files form");
    assert!(rig.cx.debug_bounds("skip-hit").is_none(), "no replace checkbox on a usage");
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.groups().iter().map(|g| g.hits.len()).sum::<usize>()),
        1,
        "no declaration"
    );
    assert!(!panel.read_with(&rig.cx, |p, _| p.preview_lines()).is_empty(), "the first usage is previewed");
    let (path, at) = panel.read_with(&rig.cx, |p, _| p.origin().cloned()).expect("the caret the usages came from");
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.rerun_usages(path, at, cx)));
    rig.until("the rerun", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        panel.read_with(cx, |p, _| !p.groups().is_empty())
    });
    rig.cx.run_until_parked();
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.tab_count()), 0, "the result is replaced, no tab is added");
}

#[gpui_kit::test]
fn cmd_e_opens_recent_files_with_the_tool_windows_at_the_left(cx: &mut TestAppContext) {
    use ide_gpui::quick::Mode;
    use ide_gpui::workspace::ToolId;
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"x\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    rig.cx.simulate_keystrokes("cmd-e");
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(quick.read_with(&rig.cx, |q, _| *q.mode() == Mode::Recent));
    assert!(rig.cx.debug_bounds("recent-tools").is_some(), "the tool windows stand at the left");
    rig.cx.simulate_keystrokes("left down down down down down down down enter");
    rig.cx.run_until_parked();
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.open_tools().1), Some(ToolId::Terminal));
}

#[gpui_kit::test]
fn the_ligature_setting_reaches_open_tabs_and_empty_hints_are_looked_up_only_when_shown(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"x\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    assert!(editors.read_with(&rig.cx, |e, _| e.hints_looked_up()), "an empty editor shows its hints");
    open(&mut rig, "a.fk");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(!editors.read_with(&rig.cx, |e, _| e.hints_looked_up()), "with a file open nothing is looked up");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert!(!view.read_with(&rig.cx, |v, _| v.ligatures()));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "editor.ligatures".into(),
        "true".into(),
    )
    .unwrap();
    backend.emit(ide_core::IdeEvent::SettingsChanged { key: "editor.ligatures".into() });
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.ligatures()), "an open tab follows the setting");
}

#[gpui_kit::test]
fn mouse_buttons_4_and_5_go_back_and_forward(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, NavigationDirection, point, px};
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"    x\n"), ("b.fk", b"y\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    open(&mut rig, "b.fk");
    let (a, b) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let rb = view.read_with(&rig.cx, |v, cx| v.state.read(cx).row_bounds(0)).unwrap();
    let at = point(rb.origin.x + px(80.), rb.origin.y + rb.size.height / 2.);
    rig.cx.simulate_mouse_down(at, MouseButton::Navigate(NavigationDirection::Back), Modifiers::none());
    let ws = rig.ws.clone();
    rig.until("back to a", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).unwrap().read(cx).path == a));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let rb = view.read_with(&rig.cx, |v, cx| v.state.read(cx).row_bounds(0)).unwrap();
    let at = point(rb.origin.x + px(80.), rb.origin.y + rb.size.height / 2.);
    rig.cx.simulate_mouse_down(at, MouseButton::Navigate(NavigationDirection::Forward), Modifiers::none());
    let ws = rig.ws.clone();
    rig.until("forward to b", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).unwrap().read(cx).path == b));
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn cmd_shift_e_lists_the_recent_places_newest_first(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"    x\n"), ("b.fk", b"y\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    open(&mut rig, "b.fk");
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    rig.cx.simulate_keystrokes("cmd-shift-e");
    rig.until("the list", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        quick.read_with(cx, |q, _| q.is_open())
    });
    quick.read_with(&rig.cx, |q, _| {
        let items: Vec<_> =
            q.items().iter().map(|i| (i.label.as_str(), i.path.file_name().unwrap().to_str().unwrap())).collect();
        assert_eq!(items, [("y", "b.fk"), ("x", "a.fk")]);
        assert!(q.items()[0].detail.contains("Just now"), "{}", q.items()[0].detail);
    });
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn cmd_shift_e_works_with_the_focus_outside_the_editor(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"    x\n"), ("b.fk", b"y\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    open(&mut rig, "b.fk");
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    let focus = rig.ws.read_with(&rig.cx, gpui::Focusable::focus_handle);
    rig.cx.update(|window, cx| window.focus(&focus, cx));
    rig.cx.simulate_keystrokes("cmd-shift-e");
    rig.until("the list", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        quick.read_with(cx, |q, _| q.is_open())
    });
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn go_to_line_leaves_context_below_the_target(cx: &mut TestAppContext) {
    let text: String = (0..300).map(|i| format!("line {i}\n")).collect();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", text.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(500.)));
    open(&mut rig, "a.fk");
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.simulate_keystrokes("cmd-l");
    rig.cx.simulate_input("20");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let (rows, row) =
        state.read_with(&rig.cx, |s, _| (s.visible_row_range().expect("laid out"), s.cursor_position().line as usize));
    assert!(rows.start + 5 <= row && row + 5 <= rows.end, "line 28 has context: visible {rows:?}, row {row}");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

/// As a debugger stop does: the Debug window opens over a background tab, then the line is shown in it.
#[gpui_kit::test]
fn a_jump_into_a_background_tab_is_visible_above_a_tool_window_opened_meanwhile(cx: &mut TestAppContext) {
    let text = "line\n".repeat(200);
    let (mut rig, _) = rig_fake(cx, &[("a.fk", text.as_bytes()), ("b.fk", b"b\n")]);
    open(&mut rig, "a.fk");
    rig.cx.run_until_parked();
    let visible = |rig: &mut Rig| {
        let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
        view.read_with(&rig.cx, |v, cx| v.state.read(cx).visible_row_range()).unwrap()
    };
    // Low enough to be covered, not so low that the jump would scroll by the old layout.
    let line = visible(&mut rig).end - 6;
    open(&mut rig, "b.fk");
    rig.cx.run_until_parked();
    rig.cx
        .update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ide_gpui::workspace::ToolId::Problems, window, cx)));
    rig.cx.run_until_parked();
    let file = rig.project().join("a.fk");
    let at = Some(ide_core::Pos::new(line as u32, 0));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, at, window, cx)));
    rig.cx.run_until_parked();
    let rows = visible(&mut rig);
    assert!(rows.start + 5 <= line && line + 5 <= rows.end, "line {line} has context: visible {rows:?}");
}

#[gpui_kit::test]
fn activating_a_tab_makes_its_file_the_most_recent(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"x\n"), ("b.fk", b"y\n")]);
    open(&mut rig, "a.fk");
    open(&mut rig, "b.fk");
    let tab = rig.cx.debug_bounds("tab-0").expect("the first tab").center();
    rig.cx.simulate_click(tab, gpui_kit::Modifiers::default());
    rig.cx.run_until_parked();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.until("a.fk at the top", |_| {
        let recent = ide_host::ops::nav::recent_files(&backend.host, &backend.window).unwrap();
        recent.first().is_some_and(|p| p.to_path_buf().ends_with("a.fk"))
    });
}

#[gpui_kit::test]
fn cmd_b_on_a_catalog_accessor_of_a_build_without_settings_opens_its_alias(cx: &mut TestAppContext) {
    let catalog: &[u8] = b"[libraries]\nktor-client = { module = \"io.ktor:ktor-client-core\", version = \"2.3.4\" }\n";
    let script: &[u8] = b"dependencies {\n    implementation(libs.ktor.client)\n}\n";
    let mut rig = common::rig_with(cx, &[("build.gradle.kts", script), ("gradle/libs.versions.toml", catalog)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "build.gradle.kts");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let at = "dependencies {\n    implementation(libs.ktor.cl".len();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx)
    });
    rig.cx.simulate_keystrokes("cmd-b");
    let toml = rig.project().join("gradle/libs.versions.toml");
    let ws = rig.ws.clone();
    rig.until("the catalog", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == toml))
    });
    let opened = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = opened.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the alias line", |cx| state.read_with(cx, |s, _| s.cursor_position().line == 1));
}

#[gpui_kit::test]
fn cmd_b_on_a_library_symbol_opens_its_source_read_only_with_the_banner(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake_with(cx, &[("a.fk", b"extern\n")], |project| {
        let script = "import zipfile,sys; zipfile.ZipFile(sys.argv[1], 'w').writestr('Lib.java', 'class Lib {}\\n')";
        let made = std::process::Command::new("python3").args(["-c", script]).arg(project.join("lib.jar")).status();
        assert!(made.unwrap().success());
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.fk");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.focus(window, cx))));
    rig.cx.simulate_keystrokes("cmd-b");
    let ws = rig.ws.clone();
    rig.until("the library source", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| v.read(cx).path.to_string_lossy().starts_with("jar:"))
        })
    });
    let lib = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    lib.read_with(&rig.cx, |v, cx| {
        assert!(v.read_only);
        assert_eq!(v.note(), Some("Library source (read-only)."));
        assert_eq!(v.name(), "Lib.java");
        assert_eq!(v.state.read(cx).text().to_string(), "class Lib {}\n");
        let description = v.library.as_ref().and_then(|l| l.description.clone()).unwrap_or_default();
        assert!(description.contains("lib.jar"), "the banner names the jar: {description:?}");
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("library-detail").is_some(), "the jar path is drawn in the banner");
}

#[test]
fn the_library_banner_offers_download_and_choose_as_the_web_does() {
    use ide_gpui::editor::Library;
    let both = Library { download: true, choose: true, ..Default::default() };
    assert_eq!(both.links(), ["Download Sources", "Choose Sources\u{2026}"]);
    let busy = Library { busy: Some(ide_core::RequestId::next()), ..both.clone() };
    assert_eq!(busy.links(), ["Cancel"]);
    assert!(Library::default().links().is_empty());
}
