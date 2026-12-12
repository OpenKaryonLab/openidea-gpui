//! Native editor workflows, exercised through the same actions used by the menus and keymap.
mod common;

use common::Rig;
use gpui_kit::component::input::EditorState;
use gpui_kit::{Action, ClipboardEntry, ClipboardItem, Entity, ExternalPaths, TestAppContext};
use ide_gpui::actions::CompareWithClipboard;
use ide_gpui::difftab::DiffTab;
use ide_gpui::recorder::{NameLastMacro, NamedMacro, PlayLastMacro, StartRecordingMacro, StopRecordingMacro};

fn editor(cx: &mut TestAppContext) -> (Rig, Entity<EditorState>) {
    let mut rig = common::rig_with(cx, &[("main.txt", b"one\ntwo\nthree\n")]);
    let path = rig.project().canonicalize().unwrap().join("main.txt");
    rig.cx.update(|window, cx| {
        ide_gpui::keymap::bind(cx);
        rig.ws.update(cx, |w, cx| w.open_file(path, None, window, cx));
    });
    let ws = rig.ws.clone();
    rig.until("the active document", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let state = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(0..0, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    (rig, state)
}

fn dispatch(rig: &mut Rig, action: impl Action) {
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(action), cx));
    rig.cx.run_until_parked();
}

fn diff(rig: &mut Rig) -> Entity<DiffTab> {
    let ws = rig.ws.clone();
    rig.until("loaded comparison", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).diff_tab().is_some_and(|(t, front)| front && !t.read(cx).is_loading())
        })
    });
    ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().unwrap().0)
}

fn close_diff(rig: &mut Rig) {
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    area.update(&mut rig.cx, |a, cx| a.close_diff(a.focused_id(), cx));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn clipboard_diff_preserves_selection_buffer_and_nontext_clipboard(cx: &mut TestAppContext) {
    let (mut rig, state) = editor(cx);
    let fragment = "мир 🌍\n日本語\n";
    let clipboard = "Über\nsecond\n";
    rig.cx.simulate_input(fragment);
    state.update(&mut rig.cx, |s, cx| s.set_selected_range(0..fragment.len(), cx));
    rig.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(clipboard.into())));
    dispatch(&mut rig, CompareWithClipboard);
    let tab = diff(&mut rig);
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.sides().cloned()), Some((clipboard.into(), fragment.into())));
    close_diff(&mut rig);
    let full = format!("{fragment}one\ntwo\nthree\n");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), full);
    assert_eq!(rig.cx.update(|_, cx| cx.read_from_clipboard().unwrap().text()), Some(clipboard.into()));
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(0..0, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    dispatch(&mut rig, CompareWithClipboard);
    let tab = diff(&mut rig);
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.sides().cloned()), Some((clipboard.into(), full)));
    close_diff(&mut rig);
    rig.cx.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                vec![std::path::PathBuf::from("example")].into(),
            ))],
        })
    });
    dispatch(&mut rig, CompareWithClipboard);
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().is_none()));
}

#[gpui_kit::test]
fn compare_three_files_visits_either_side_and_leaves_the_original_alone(cx: &mut TestAppContext) {
    let mut rig =
        common::rig_with(cx, &[("left", b"a\nB\nc\nd\n"), ("original", b"a\nb\nc\nd\n"), ("right", b"a\nb\nc\nD\n")]);
    let paths: Vec<_> = ["left", "original", "right"].map(|s| rig.project().join(s)).into();
    let original = paths[1].clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.compare_files(paths, window, cx)));
    let tab = diff(&mut rig);
    tab.update(&mut rig.cx, |t, cx| {
        assert_eq!(t.three_way_changes(), Some((2, None)));
        t.next_change(cx);
        assert_eq!(t.three_way_changes(), Some((2, Some(0))));
        t.next_change(cx);
        assert_eq!(t.three_way_changes(), Some((2, Some(1))));
        t.previous_change(cx);
        assert_eq!(t.three_way_changes(), Some((2, Some(0))));
    });
    close_diff(&mut rig);
    assert_eq!(std::fs::read_to_string(original).unwrap(), "a\nb\nc\nd\n");
}

fn listed(rig: &mut Rig, query: &str) -> Vec<String> {
    use ide_gpui::everywhere::{Sec, Tab};
    let search = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.search_everywhere(Tab::Actions, window, cx)));
    rig.cx.run_until_parked();
    // Find Action listens for InputEvent::Change, which set_value intentionally skips.
    rig.cx.simulate_input(query);
    rig.cx.run_until_parked();
    let labels = search.read_with(&rig.cx, |s, cx| {
        assert_eq!(s.input().read(cx).value().as_ref(), query);
        s.entries(Sec::Actions).iter().map(|e| e.label.clone()).collect()
    });
    search.update_in(&mut rig.cx, |s, window, cx| s.close(window, cx));
    rig.cx.run_until_parked();
    labels
}

#[gpui_kit::test]
fn record_insert_move_name_bind_delete_and_remove_from_find_action(cx: &mut TestAppContext) {
    let (mut rig, state) = editor(cx);
    dispatch(&mut rig, StartRecordingMacro);
    rig.cx.simulate_input("x");
    rig.cx.simulate_keystrokes("down");
    dispatch(&mut rig, StopRecordingMacro);
    assert_eq!(state.read_with(&rig.cx, |s, _| s.selected_range().start), 6);
    state.update(&mut rig.cx, |s, cx| s.set_selected_range(5..5, cx));
    dispatch(&mut rig, PlayLastMacro);
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), "xone\nxtwo\nthree\n");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.selected_range().start), 11);

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    dispatch(&mut rig, NameLastMacro);
    rig.cx.simulate_input("Prefix");
    overlay.update_in(&mut rig.cx, |o, window, cx| o.choose("Save", window, cx));
    rig.cx.run_until_parked();
    let names = rig.cx.update(|_, cx| ide_gpui::recorder::names(cx));
    assert_eq!(names.len(), 1);
    let id = names[0].0;
    assert_eq!(names[0].1, "Prefix");
    let labels = listed(&mut rig, "Prefix");
    assert!(labels.iter().any(|s| s == "Play Macro · Prefix"), "{labels:?}");
    assert!(labels.iter().any(|s| s == "Delete Macro · Prefix"), "{labels:?}");
    let action = NamedMacro { id, delete: false };
    rig.cx.update(|_, cx| {
        ide_gpui::settings::keymap::apply(
            &[(format!("macros.play.{id}"), vec!["Ctrl+Alt+Shift+Y".to_string()])].into(),
            cx,
        );
        assert!(cx.key_bindings().borrow().bindings_for_action(&action).next().is_some());
    });
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(10..10, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("ctrl-alt-shift-y");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), "xone\nxtwo\nxthree\n");
    dispatch(&mut rig, NamedMacro { id, delete: true });
    overlay.update_in(&mut rig.cx, |o, window, cx| o.choose("Delete", window, cx));
    rig.cx.run_until_parked();
    assert!(!listed(&mut rig, "Prefix").iter().any(|s| s.contains("Macro · Prefix")));
    rig.cx.update(|_, cx| {
        assert!(ide_gpui::recorder::names(cx).is_empty());
        assert!(cx.key_bindings().borrow().bindings_for_action(&action).next().is_none());
    });
}
