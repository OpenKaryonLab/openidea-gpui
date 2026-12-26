//! The Bookmarks tool window and the bookmark keys, through real keys and clicks.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{AppContext as _, Modifiers, MouseButton, TestAppContext, point, px};

#[gpui_kit::test]
fn f3_and_mnemonics_fill_the_window_and_a_click_goes_to_the_line(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = |rig: &mut common::Rig, row: u32| {
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_cursor_position(Position::new(row, 0), window, cx);
        });
        rig.cx.run_until_parked();
    };
    let line = |rig: &common::Rig| view.read_with(&rig.cx, |v, cx| v.cursor(cx).line);
    let bookmarks = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    let items = |rig: &common::Rig| {
        bookmarks.read_with(&rig.cx, |b, _| b.items().iter().map(|i| (i.line, i.mnemonic)).collect::<Vec<_>>())
    };

    at(&mut rig, 1);
    rig.cx.simulate_keystrokes("f3");
    at(&mut rig, 2);
    rig.cx.simulate_keystrokes("ctrl-shift-1");
    assert_eq!(items(&rig), [(1, None), (2, Some('1'))]);

    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    at(&mut rig, 0);
    let row = rig.cx.debug_bounds("bookmark-row-0").expect("the first bookmark").center();
    rig.cx.simulate_click(row, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 0, "a click only selects");
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(line(&rig), 1, "Enter goes to the bookmarked line");

    at(&mut rig, 0);
    rig.cx.simulate_keystrokes("ctrl-1");
    assert_eq!(line(&rig), 2, "Ctrl+1 goes to the bookmark with mnemonic 1");

    let row = rig.cx.debug_bounds("bookmark-row-0").expect("the first bookmark").center();
    rig.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    let delete = rig.cx.debug_bounds("bookmark-menu-1").expect("Delete Bookmark").center();
    rig.cx.simulate_click(delete, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(items(&rig), [(2, Some('1'))]);
}

fn open_a(rig: &mut Rig) -> gpui_kit::Entity<ide_gpui::editor::DocView> {
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn gutter_at(
    rig: &mut Rig,
    view: &gpui_kit::Entity<ide_gpui::editor::DocView>,
    row: usize,
) -> gpui_kit::Point<gpui_kit::Pixels> {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.run_until_parked();
    let bounds = state.read_with(&rig.cx, |s, _| s.row_bounds(row)).expect("the row is laid out");
    point(bounds.origin.x + px(6.), bounds.origin.y + bounds.size.height / 2.)
}

fn type_into_prompt(rig: &mut Rig, text: &str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned()).expect("the prompt field");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx)));
}

fn answer(rig: &mut Rig, label: &'static str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
    rig.cx.run_until_parked();
}

fn title(rig: &Rig) -> Option<String> {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned))
}

#[gpui_kit::test]
fn the_gutter_menu_and_cmd_click_bookmark_a_line_and_rename_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n")]);
    let view = open_a(&mut rig);
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    let items =
        |rig: &Rig| store.read_with(&rig.cx, |b, _| b.items().iter().map(|i| (i.line, i.label())).collect::<Vec<_>>());
    let at = gutter_at(&mut rig, &view, 1);
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    let add = rig.cx.debug_bounds("gutter-menu-1").expect("Add Bookmark").center();
    rig.cx.simulate_click(add, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(items(&rig), [(1, "two".to_owned())]);

    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    let rename = rig.cx.debug_bounds("gutter-menu-2").expect("Rename Bookmark").center();
    rig.cx.simulate_click(rename, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(title(&rig).as_deref(), Some("Rename Bookmark"));
    type_into_prompt(&mut rig, "the second");
    answer(&mut rig, "Rename");
    assert_eq!(items(&rig), [(1, "the second".to_owned())]);

    let third = gutter_at(&mut rig, &view, 2);
    rig.cx.simulate_mouse_down(third, MouseButton::Left, Modifiers { platform: true, ..Modifiers::none() });
    rig.cx.simulate_mouse_up(third, MouseButton::Left, Modifiers { platform: true, ..Modifiers::none() });
    rig.cx.run_until_parked();
    assert_eq!(items(&rig).len(), 2, "cmd-click in the gutter toggles a bookmark");
}

#[gpui_kit::test]
fn alt_f3_asks_for_a_mnemonic_and_f2_in_the_window_renames(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n")]);
    let view = open_a(&mut rig);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(2, 0), window, cx);
    });
    rig.cx.simulate_keystrokes("alt-f3");
    assert_eq!(title(&rig).as_deref(), Some("Bookmark with Mnemonic"));
    type_into_prompt(&mut rig, "k");
    answer(&mut rig, "Set");
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    assert_eq!(store.read_with(&rig.cx, |b, _| b.items()[0].mnemonic), Some('K'));

    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    let row = rig.cx.debug_bounds("bookmark-row-0").expect("the bookmark").center();
    rig.cx.simulate_click(row, Modifiers::default());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("f2");
    assert_eq!(title(&rig).as_deref(), Some("Rename Bookmark"));
    type_into_prompt(&mut rig, "last");
    answer(&mut rig, "Rename");
    assert_eq!(store.read_with(&rig.cx, |b, _| b.items()[0].label()), "last");
}

#[gpui_kit::test]
fn the_project_tree_bookmarks_a_file_and_the_window_lists_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n")]);
    rig.until("the file row", |cx| {
        cx.update(|window, _| window.refresh());
        cx.debug_bounds("tree-row-0").is_some()
    });
    let row = rig.cx.debug_bounds("tree-row-0").expect("the file row").center();
    rig.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    let add = rig.cx.debug_bounds("tree-menu-40").expect("Add Bookmark in the tree menu").center();
    rig.cx.simulate_click(add, Modifiers::default());
    rig.cx.run_until_parked();
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    let paths = store.read_with(&rig.cx, |b, _| {
        b.paths().iter().map(|p| p.path.file_name().unwrap().to_owned()).collect::<Vec<_>>()
    });
    assert_eq!(paths, ["a.txt"]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    assert!(rig.cx.debug_bounds("bookmark-row-0").is_some());
}

#[gpui_kit::test]
fn a_bookmark_edit_is_written_later_and_off_the_ui_thread(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let store = cx.new(|_| ide_gpui::bookmarks::Bookmarks::new(data.path().to_owned()));
    let root = std::path::PathBuf::from("/proj");
    store.update(cx, |b, cx| {
        b.set_root(Some(root), cx);
        b.toggle(std::path::Path::new("/proj/a.txt"), 3, "x", None, cx);
    });
    let written = || std::fs::read_dir(data.path().join("bookmarks")).is_ok_and(|mut d| d.next().is_some());
    cx.run_until_parked();
    assert!(!written(), "the edit is not written at once");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    for _ in 0..200 {
        cx.run_until_parked();
        if written() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(written(), "the edit is written after the pause");
}

#[gpui_kit::test]
fn remove_all_asks_first(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n")]);
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    rig.cx.update(|_, cx| store.update(cx, |b, cx| b.toggle(std::path::Path::new("/p/a.txt"), 0, "x", None, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    let trash = rig.cx.debug_bounds("bookmarks-remove-all").expect("the trash button").center();
    rig.cx.simulate_click(trash, Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(title(&rig).as_deref(), Some("Remove All Bookmarks"));
    assert_eq!(store.read_with(&rig.cx, |b, _| b.items().len()), 1);
    answer(&mut rig, "Remove All");
    assert_eq!(store.read_with(&rig.cx, |b, _| b.items().len()), 0);
}

fn right_click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}")).center();
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn named_lists_are_made_renamed_given_a_default_and_deleted_from_the_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n")]);
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    rig.cx.update(|_, cx| store.update(cx, |b, cx| b.toggle(std::path::Path::new("/p/a.txt"), 0, "x", None, cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx)));
    rig.cx.run_until_parked();
    let names =
        |rig: &Rig| store.read_with(&rig.cx, |b, _| b.lists().iter().map(|l| l.name.clone()).collect::<Vec<_>>());
    assert_eq!(names(&rig).len(), 1);

    right_click(&mut rig, "bookmark-list-0");
    click(&mut rig, "bookmark-list-menu-0");
    assert_eq!(title(&rig).as_deref(), Some("New Bookmark List"));
    type_into_prompt(&mut rig, "Work");
    answer(&mut rig, "Create");
    assert_eq!(names(&rig)[1], "Work");

    right_click(&mut rig, "bookmark-list-1");
    click(&mut rig, "bookmark-list-menu-2");
    let default = store.read_with(&rig.cx, |b, _| b.lists().iter().position(|l| l.id == b.default_list()));
    assert_eq!(default, Some(1), "Make Default");

    right_click(&mut rig, "bookmark-list-1");
    click(&mut rig, "bookmark-list-menu-1");
    assert_eq!(title(&rig).as_deref(), Some("Rename Bookmark List"));
    type_into_prompt(&mut rig, "Later");
    answer(&mut rig, "Rename");
    assert_eq!(names(&rig)[1], "Later");

    let id = store.read_with(&rig.cx, |b, _| b.lists()[1].id.clone());
    rig.cx.update(|_, cx| store.update(cx, |b, cx| b.move_to_list(ide_gpui::bookmarks::Mark::Line(0), &id, cx)));
    assert_eq!(store.read_with(&rig.cx, |b, _| b.list_of(ide_gpui::bookmarks::Mark::Line(0)).to_owned()), id);

    right_click(&mut rig, "bookmark-list-1");
    click(&mut rig, "bookmark-list-menu-3");
    assert_eq!(title(&rig).as_deref(), Some("Delete Bookmark List"));
    answer(&mut rig, "Delete");
    assert_eq!(names(&rig).len(), 1);
    assert_eq!(store.read_with(&rig.cx, |b, _| b.items().len()), 0, "the bookmark went with its list");
}

#[gpui_kit::test]
fn lists_and_the_list_of_each_bookmark_are_kept_with_the_project(cx: &mut TestAppContext) {
    use ide_gpui::bookmarks::{Bookmarks, Mark};
    let data = tempfile::tempdir().unwrap();
    let root = std::path::PathBuf::from("/proj");
    let store = cx.new(|_| Bookmarks::new(data.path().to_owned()));
    store.update(cx, |b, cx| {
        b.set_root(Some(root.clone()), cx);
        b.toggle(std::path::Path::new("/proj/a.txt"), 3, "x", None, cx);
        b.toggle(std::path::Path::new("/proj/a.txt"), 5, "y", None, cx);
        let id = b.new_list("Work", cx).unwrap();
        b.move_to_list(Mark::Line(1), &id, cx);
        assert!(b.new_list(" Work ", cx).is_err(), "a name is taken once");
        assert!(b.new_list("  ", cx).is_err());
        b.set_default_list(&id, cx);
    });
    drop(store);
    cx.run_until_parked();
    let store = cx.new(|_| Bookmarks::new(data.path().to_owned()));
    store.update(cx, |b, cx| b.set_root(Some(root), cx));
    store.read_with(cx, |b, _| {
        assert_eq!(b.lists().iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["proj", "Work"]);
        assert_eq!(b.default_list(), b.lists()[1].id);
        assert_eq!(b.list_of(Mark::Line(0)), b.lists()[0].id);
        assert_eq!(b.list_of(Mark::Line(1)), b.lists()[1].id);
    });
}

#[gpui_kit::test]
fn the_move_to_another_list_menu_moves_a_bookmark(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n")]);
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    rig.cx.update(|_, cx| {
        store.update(cx, |b, cx| {
            b.toggle(std::path::Path::new("/p/a.txt"), 0, "x", None, cx);
            b.new_list("Work", cx).unwrap();
        })
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx)));
    rig.cx.run_until_parked();
    right_click(&mut rig, "bookmark-row-0");
    let sub = rig.cx.debug_bounds("bookmark-menu-sub-2").expect("Move to Another List").center();
    rig.cx.simulate_mouse_move(sub, None, Modifiers::none());
    rig.cx.run_until_parked();
    click(&mut rig, "bookmark-menu-2-101");
    let moved = store.read_with(&rig.cx, |b, _| b.list_of(ide_gpui::bookmarks::Mark::Line(0)) == b.lists()[1].id);
    assert!(moved, "the bookmark is in the Work list");
}

#[gpui_kit::test]
fn a_file_bookmark_stays_in_the_list_it_was_made_in(cx: &mut TestAppContext) {
    use ide_gpui::bookmarks::{Bookmarks, Mark, PathBookmark};
    let data = tempfile::tempdir().unwrap();
    let store = cx.new(|_| Bookmarks::new(data.path().to_owned()));
    store.update(cx, |b, cx| {
        b.toggle_paths(&[PathBookmark { path: "/p/a.txt".into(), dir: false }], cx);
        let a = b.default_list().to_owned();
        let work = b.new_list("Work", cx).unwrap();
        b.set_default_list(&work, cx);
        b.delete_list(&work, cx);
        assert_eq!(b.paths().len(), 1);
        assert_eq!(b.list_of(Mark::Path(0)), a);
    });
}

#[gpui_kit::test]
fn a_list_header_selects_without_folding_and_delete_asks_with_the_list_name(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    assert!(rig.cx.debug_bounds("bookmark-list-0").is_some(), "the header of a lone empty list is there");
    rig.cx.update(|_, cx| store.update(cx, |b, cx| b.toggle(std::path::Path::new("/p/a.txt"), 0, "x", None, cx)));
    rig.cx.update(|_, cx| store.update(cx, |b, cx| drop(b.new_list("Work", cx))));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());

    click(&mut rig, "bookmark-list-0");
    rig.cx.update(|window, _| window.refresh());
    assert!(rig.cx.debug_bounds("bookmark-row-0").is_some(), "a click on the header does not fold the list");
    click(&mut rig, "bookmark-list-fold-0");
    rig.cx.update(|window, _| window.refresh());
    assert!(rig.cx.debug_bounds("bookmark-row-0").is_none(), "the chevron folds it");
    click(&mut rig, "bookmark-list-fold-0");

    rig.cx.simulate_keystrokes("delete");
    rig.cx.run_until_parked();
    assert_eq!(title(&rig).as_deref(), Some("Delete Bookmark List"));
}

#[gpui_kit::test]
fn bookmark_open_tabs_puts_the_files_of_the_tabs_into_a_new_list(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n"), ("b.txt", b"two\n"), ("c.txt", b"three\n")]);
    open_a(&mut rig);
    let b = rig.project().join("b.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(b.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("both tabs", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    let bookmarks = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    // One of the files is bookmarked in the default list already: it moves.
    let marked = ide_gpui::bookmarks::PathBookmark { path: b, dir: false };
    rig.cx.update(|_, cx| bookmarks.update(cx, |s, cx| s.toggle_paths(&[marked], cx)));
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(ide_gpui::bookmarks::BookmarkOpenTabs);
    rig.cx.run_until_parked();
    rig.cx.simulate_input("Review");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    bookmarks.read_with(&rig.cx, |s, _| {
        let list = s.lists().iter().find(|l| l.name == "Review").expect("the new list").id.clone();
        let names: Vec<_> = s.paths().iter().map(|p| p.path.file_name().unwrap().to_owned()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!((0..2).all(|i| s.list_of(ide_gpui::bookmarks::Mark::Path(i)) == list));
    });
}

#[gpui_kit::test]
fn autoscroll_to_source_shows_the_selected_bookmark_and_leaves_the_keyboard_in_the_list(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n"), ("b.txt", b"x\ny\n")]);
    let view = open_a(&mut rig);
    let bookmarks = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    let (a, b) = (rig.project().join("a.txt"), rig.project().join("b.txt"));
    rig.cx.update(|_, cx| {
        bookmarks.update(cx, |s, cx| {
            s.toggle(&a, 1, "two", None, cx);
            s.toggle(&a, 2, "three", None, cx);
            s.toggle(&b, 1, "y", None, cx);
        });
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx));
    });
    let click = |rig: &mut Rig, name: &'static str| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}")).center();
        rig.cx.simulate_click(at, Modifiers::none());
        rig.cx.run_until_parked();
    };
    let line = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.cursor(cx).line);
    click(&mut rig, "bookmark-row-0");
    assert_eq!(line(&rig), 0, "off by default");
    click(&mut rig, "bookmarks-options");
    click(&mut rig, "bookmark-options-menu-0");
    click(&mut rig, "bookmark-row-1");
    assert_eq!(line(&rig), 2);
    rig.cx.simulate_keystrokes("up");
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 1, "the arrow keys stay in the list and show the next bookmark");
    rig.cx.simulate_keystrokes("down down");
    let ws = rig.ws.clone();
    rig.until("the other file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("b.txt")))
    });
    rig.cx.run_until_parked();
    let shown = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(shown.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 1);
    rig.cx.simulate_keystrokes("up");
    rig.until("the first file again", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("a.txt")))
    });
}

/// Switching to a branch without the file must not lose or open its bookmarks.
#[gpui_kit::test]
fn bookmarks_of_files_that_are_not_on_disk_stay_and_work_again_when_they_return(cx: &mut TestAppContext) {
    use ide_gpui::bookmarks::{Mark, PathBookmark};
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n"), ("b.txt", b"x\n"), ("dir/c.txt", b"x\n")]);
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    let (a, dir) = (rig.project().join("a.txt"), rig.project().join("dir"));
    rig.cx.update(|_, cx| {
        store.update(cx, |s, cx| {
            s.toggle(&a, 1, "two", Some('1'), cx);
            s.toggle_paths(&[PathBookmark { path: dir.clone(), dir: true }], cx);
        })
    });
    let away = |cx: &gpui_kit::App| {
        let s = store.read(cx);
        (s.away(Mark::Line(0)).is_some(), s.away(Mark::Path(0)).is_some())
    };
    std::fs::remove_file(&a).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    rig.until("both are away", |cx| cx.update(|_, cx| away(cx)) == (true, true));
    assert_eq!(store.read_with(&rig.cx, |s, _| (s.items().len(), s.paths().len())), (1, 1));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks_panel());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.goto_mnemonic('1', window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let notice = overlay.read_with(&rig.cx, |o, _| o.notice().map(|(_, text)| text.to_string()));
    assert_eq!(notice.as_deref(), Some("This file is not on disk now"));

    // A file now stands where the folder was: that is not the bookmarked folder.
    std::fs::write(&dir, "file").unwrap();
    std::fs::write(&a, "one\ntwo\n").unwrap();
    rig.until("only the folder is away", |cx| cx.update(|_, cx| away(cx)) == (false, true));
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.goto_mnemonic('1', window, cx)));
    let ws = rig.ws.clone();
    rig.until("the bookmarked file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
}

/// A reload that shortens the file keeps the bookmarks of its lost lines until the text is back.
#[gpui_kit::test]
fn a_bookmark_on_a_line_that_a_reload_removed_returns_with_the_text(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\nfour\n")]);
    let view = open_a(&mut rig);
    let store = rig.ws.read_with(&rig.cx, |w, _| w.bookmarks());
    let a = rig.project().join("a.txt");
    rig.cx.update(|_, cx| store.update(cx, |s, cx| s.toggle(&a, 2, "three", None, cx)));
    let text = |cx: &gpui_kit::App| view.read(cx).state.read(cx).text().to_string();
    let lines = |rig: &Rig| store.read_with(&rig.cx, |s, _| (s.lines_in(&a), s.items().len()));

    std::fs::write(&a, "one\n").unwrap();
    rig.until("the reload", |cx| cx.update(|_, cx| text(cx)) == "one\n");
    assert_eq!(lines(&rig), (vec![], 1), "kept, but on no line");
    std::fs::write(&a, "one\ntwo\nthree\nfour\n").unwrap();
    rig.until("the text again", |cx| cx.update(|_, cx| text(cx)) == "one\ntwo\nthree\nfour\n");
    assert_eq!(lines(&rig), (vec![2], 1));

    // Deleting the line in the editor deletes its bookmark.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state
        .update_in(&mut rig.cx, |s, window, cx| s.edit_atomic(&[(4..14, String::new())], &[(4..4, false)], window, cx));
    rig.cx.run_until_parked();
    assert_eq!(lines(&rig), (vec![], 0));
}

#[gpui_kit::test]
fn the_window_lists_the_line_breakpoints_and_its_menu_turns_them_off_and_deletes_them(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n")]);
    let file = rig.project().join("a.txt");
    let breakpoints = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| {
        ide_gpui::keymap::bind(cx);
        breakpoints.update(cx, |b, cx| {
            b.toggle(&file, 0, cx);
            b.toggle(&file, 2, cx);
            b.update(&file, 2, |b| b.condition = Some("x > 1".into()), cx);
        });
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Bookmarks, cx));
    });
    let draw = |rig: &mut Rig| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    };
    draw(&mut rig);
    let row = rig.cx.debug_bounds("bookmark-breakpoint-0").expect("the first breakpoint").center();
    rig.cx.simulate_click(row, Modifiers::default());
    rig.cx.simulate_keystrokes("down enter");
    let ws = rig.ws.clone();
    rig.until("the line of the second breakpoint", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).cursor(cx).line == 2))
    });

    let pick = |rig: &mut Rig, item: &'static str| {
        draw(rig);
        let row = rig.cx.debug_bounds("bookmark-breakpoint-1").expect("the second breakpoint").center();
        rig.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        rig.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
        draw(rig);
        let at = rig.cx.debug_bounds(item).expect("the menu item").center();
        rig.cx.simulate_click(at, Modifiers::default());
        draw(rig);
    };
    let states = |rig: &Rig| {
        breakpoints.read_with(&rig.cx, |b, _| b.in_file(&file).iter().map(|b| (b.line, b.enabled)).collect::<Vec<_>>())
    };
    pick(&mut rig, "bookmark-breakpoint-menu-1");
    assert_eq!(states(&rig), [(0, true), (2, false)]);
    pick(&mut rig, "bookmark-breakpoint-menu-2");
    assert_eq!(states(&rig), [(0, true)]);
}
