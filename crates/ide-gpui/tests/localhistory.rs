//! Local History: the editor menu opens the revisions of the file; a click on a revision diffs it against the text on
//! disk and Revert writes it back.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Modifiers, MouseButton, TestAppContext};

const ROWS: [&str; 6] =
    ["history-row-0", "history-row-1", "history-row-2", "history-row-3", "history-row-4", "history-row-5"];

fn redraw(rig: &mut Rig) {
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_editor_menu_opens_the_history_and_revert_writes_a_revision_back(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    let open = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(open, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes("x cmd-s");
    let on_disk = file.clone();
    rig.until("the save", move |_| std::fs::read_to_string(&on_disk).is_ok_and(|t| t == "xone\n"));

    let (row, code) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::FoldIcons).unwrap();
        (s.row_bounds(0).expect("laid out"), x + width)
    });
    let at = gpui_kit::point(code + gpui_kit::px(40.), row.center().y);
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(&mut rig);
    rig.cx.simulate_keystrokes("l enter enter");
    let rows = |rig: &mut Rig| {
        redraw(rig);
        ROWS.iter().filter(|r| rig.cx.debug_bounds(r).is_some()).count()
    };
    let mut n = 0;
    for _ in 0..200 {
        n = rows(&mut rig);
        if n > 0 {
            break;
        }
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
    }
    assert!(n >= 1, "the history tab lists the revisions");

    // The menu gave the keyboard to the list.
    rig.cx.simulate_keystrokes("end");
    redraw(&mut rig);
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("y".to_owned(), window, cx)));
    let revert = rig.cx.debug_bounds("history-revert").expect("the Revert button");
    rig.cx.simulate_click(revert.center(), Modifiers::none());
    redraw(&mut rig);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| {
        assert!(o.body().is_some_and(|b| b.contains("Unsaved changes in a.txt will be replaced")))
    });
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.labels(), ["Revert", "Cancel"]));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Revert", window, cx)));
    let on_disk = file.clone();
    rig.until("the revert", move |_| std::fs::read_to_string(&on_disk).is_ok_and(|t| t == "one\n"));

    let tab = the_tab(&rig);
    let chosen = |cx: &gpui_kit::VisualTestContext| {
        tab.read_with(cx, |t, _| t.history.as_ref().map(|h| (h.entries.len(), h.entries[h.active].id.clone())).unwrap())
    };
    let executor = rig.cx.executor();
    rig.until("the revert in the list", |cx| {
        executor.advance_clock(std::time::Duration::from_millis(50));
        chosen(cx).0 > n
    });
    let (len, reverted) = chosen(&rig.cx);
    tab.read_with(&rig.cx, |t, _| {
        let h = t.history.as_ref().unwrap();
        assert_eq!(h.active, len - 1, "the revision reverted to stays selected");
    });
    rig.cx.simulate_keystrokes("up");
    assert_ne!(chosen(&rig.cx).1, reverted, "the arrow keys move through the revisions");
    rig.cx.simulate_keystrokes("end");
    assert_eq!(chosen(&rig.cx).1, reverted);
}

fn save_as(rig: &mut Rig, name: &str, keys: &str, text: &str) {
    let file = dunce::canonicalize(rig.project()).unwrap().join(name);
    let open = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(open, None, window, cx)));
    let ws = rig.ws.clone();
    let want = name.to_owned();
    rig.until("the tab", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(&want)))
    });
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
    });
    rig.cx.simulate_keystrokes(keys);
    let want = text.to_owned();
    rig.until("the save", move |_| std::fs::read_to_string(&file).is_ok_and(|t| t == want));
}

fn the_tab(rig: &Rig) -> gpui_kit::Entity<ide_gpui::difftab::DiffTab> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().map(|(t, _)| t)).expect("the history tab")
}

#[gpui_kit::test]
fn recent_changes_open_a_file_history_whose_selected_revisions_diff_each_other(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n"), ("b.txt", b"two\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    save_as(&mut rig, "a.txt", "x cmd-s", "xone\n");
    save_as(&mut rig, "a.txt", "y cmd-s", "yxone\n");
    save_as(&mut rig, "b.txt", "z cmd-s", "ztwo\n");
    // The save is on disk before it is in the history.
    let root = dunce::canonicalize(rig.project()).unwrap();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let latest = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut asked = None;
    rig.until("b.txt in the history", |cx| {
        if asked.is_none() {
            let list = cx.update(|_, cx| git.read(cx).read_history(root.clone(), cx));
            let latest = latest.clone();
            asked = Some(cx.update(|_, cx| {
                cx.spawn(async move |_| *latest.borrow_mut() = list.await.map(|h| h.entries).unwrap_or_default())
            }));
        }
        cx.run_until_parked();
        let entries = std::mem::take(&mut *latest.borrow_mut());
        if entries.is_empty() {
            return false;
        }
        asked = None;
        ide_gpui::difftab::recent_changes(entries).first().is_some_and(|e| e.path.0.ends_with("b.txt"))
    });

    rig.cx.simulate_keystrokes("alt-shift-c");
    let mut shown = false;
    for _ in 0..200 {
        redraw(&mut rig);
        shown = rig.cx.debug_bounds("recent-changes-0").is_some();
        if shown {
            break;
        }
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
    }
    assert!(shown, "Recent Changes lists the latest events");
    rig.cx.simulate_keystrokes("down enter");
    redraw(&mut rig);
    assert!(rig.cx.debug_bounds("recent-changes-0").is_none(), "Enter picked the row and closed the list");
    let tab = the_tab(&rig);
    let root = tab.read_with(&rig.cx, |t, _| t.history.as_ref().map(|h| h.root.clone())).unwrap();
    assert!(root.ends_with("b.txt"), "the newest event is the save of b.txt: {root:?}");

    let dir = dunce::canonicalize(rig.project()).unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_local_history(dir.clone(), window, cx)));
    let mut rows = Vec::new();
    for _ in 0..200 {
        redraw(&mut rig);
        let tab = the_tab(&rig);
        rows = tab.read_with(&rig.cx, |t, _| {
            t.history
                .as_ref()
                .map(|h| h.entries.iter().map(|e| (e.path.0.clone(), e.size)).collect())
                .unwrap_or_default()
        });
        if rows.len() >= 3 {
            break;
        }
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
    }
    let tab = the_tab(&rig);
    assert!(tab.read_with(&rig.cx, |t, _| t.history.as_ref().unwrap().folder()), "a folder lists the files under it");
    assert!(
        rows.iter().any(|(p, _)| p.ends_with("a.txt")) && rows.iter().any(|(p, _)| p.ends_with("b.txt")),
        "{rows:?}"
    );

    let row = |size: u64| rows.iter().position(|(p, s)| p.ends_with("a.txt") && *s == size).expect("a revision");
    let (newer, older) = (row(5), row(4));
    redraw(&mut rig);
    let at = rig.cx.debug_bounds(ROWS[newer]).unwrap();
    rig.cx.simulate_click(at.center(), Modifiers::none());
    redraw(&mut rig);
    let at = rig.cx.debug_bounds(ROWS[older]).unwrap();
    rig.cx.simulate_click(at.center(), Modifiers { platform: true, ..Modifiers::none() });
    let mut sides = None;
    for _ in 0..100 {
        redraw(&mut rig);
        sides = tab.read_with(&rig.cx, |t, _| t.sides().cloned());
        if sides.as_ref().is_some_and(|s| s.0 == "one\n" && s.1 == "xone\n") {
            break;
        }
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
    }
    assert_eq!(
        sides,
        Some(("one\n".to_owned(), "xone\n".to_owned())),
        "two selected revisions diff each other, not the disk"
    );
}

#[gpui_kit::test]
fn the_history_of_selected_lines_lists_the_revisions_that_changed_them(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    save_as(&mut rig, "a.txt", "x cmd-s", "xone\ntwo\nthree\n");
    save_as(&mut rig, "a.txt", "down z cmd-s", "xone\nztwo\nthree\n");
    save_as(&mut rig, "a.txt", "enter cmd-s", "\nxone\nztwo\nthree\n");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let line = |rig: &mut Rig, text: &str| {
        state.update_in(&mut rig.cx, |s, window, cx| {
            let at = s.text().to_string().find(text).unwrap();
            s.set_selected_range(at..at + 1, cx);
            s.focus(window, cx);
        });
        rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::LocalHistoryShowForSelection), cx));
        redraw(rig);
        let tab = the_tab(rig);
        let probe = tab.clone();
        rig.until("the revisions", |cx| {
            probe.read_with(cx, |t, _| !t.is_loading() && t.history.as_ref().is_some_and(|h| h.note.is_none()))
        });
        tab
    };
    let tab = line(&mut rig, "ztwo");
    let count = |rig: &Rig, tab: &gpui_kit::Entity<ide_gpui::difftab::DiffTab>| {
        tab.read_with(&rig.cx, |t, _| t.history.as_ref().unwrap().entries.len())
    };
    rig.until("one revision", |cx| {
        tab.read_with(cx, |t, _| t.sides().is_some_and(|s| *s == ("two\n".to_owned(), "ztwo\n".to_owned())))
    });
    assert_eq!(count(&rig, &tab), 1, "the revisions that only moved the line are left out");
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.heading()), "Local History: a.txt:3-3");
    redraw(&mut rig);
    assert!(rig.cx.debug_bounds("history-revert").is_none(), "a part of a file is not reverted");

    let tab = line(&mut rig, "three");
    redraw(&mut rig);
    assert_eq!(count(&rig, &tab), 0, "a line that never changed has no history");
}
