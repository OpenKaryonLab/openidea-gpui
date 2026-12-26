//! Editor groups: one document in two groups, closing, quitting, and the session that brings them back.

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, WindowOptions};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::workspace::{Quit, SplitAndMoveRight, Workspace};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Rig {
    ws: Entity<Workspace>,
    cx: VisualTestContext,
    base: PathBuf,
    project: PathBuf,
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

    fn groups(&self) -> Vec<Vec<String>> {
        let names = |p: Vec<PathBuf>| p.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        self.ws.read_with(&self.cx, |w, cx| w.editors().read(cx).group_paths(cx).into_iter().map(names).collect())
    }

    fn type_text(&mut self, text: &str) {
        let view = self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
        let state = view.read_with(&self.cx, |v, _| v.state.clone());
        self.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
        self.cx.run_until_parked();
    }

    fn prompt(&self) -> Option<String> {
        let overlay = self.ws.read_with(&self.cx, |w, _| w.overlay().clone());
        overlay.read_with(&self.cx, |o, _| o.title().map(str::to_owned))
    }

    fn answer(&mut self, label: &'static str) {
        let overlay = self.ws.read_with(&self.cx, |w, _| w.overlay().clone());
        self.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        self.cx.run_until_parked();
    }

    fn recovery_files(&self) -> usize {
        std::fs::read_dir(self.base.join("data/recovery"))
            .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).count())
            .unwrap_or(0)
    }

    fn session_file(&self) -> Option<PathBuf> {
        std::fs::read_dir(self.base.join("data/sessions"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "json"))
    }
}

fn rig(cx: &mut TestAppContext, base: &Path, files: &[(&str, &str)]) -> Rig {
    cx.executor().allow_parking();
    let project = base.join("project");
    std::fs::create_dir_all(&project).unwrap();
    for (name, text) in files {
        if !project.join(name).exists() {
            std::fs::write(project.join(name), text).unwrap();
        }
    }
    let project = dunce::canonicalize(&project).unwrap();
    let (start, dirs) = (project.clone(), Dirs::under(base));
    ide_gpui::trust::record_restricted(&Dirs::under(base).data, &project);
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        ide_gpui::keymap::bind(cx);
        Backend::init(cx, dirs).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    let mut rig = Rig { ws, cx: VisualTestContext::from_window(handle, cx), base: base.to_path_buf(), project };
    rig.until("the project", |r| r.ws.read_with(&r.cx, |w, _| w.project().is_some()));
    rig
}

#[gpui_kit::test]
fn one_document_in_two_groups_keeps_one_text_and_closes_safely(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    rig.open("a.txt");
    rig.cx.simulate_keystrokes("cmd-\\");
    rig.cx.run_until_parked();
    assert_eq!(rig.groups(), [["a.txt"], ["a.txt"]]);
    assert_eq!(rig.tabs(), 1);
    rig.type_text("X");
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).dirty(cx).len()), 1);
    rig.until("one recovery file", |r| r.recovery_files() == 1);

    let (area, view) = rig.ws.read_with(&rig.cx, |w, cx| (w.editors().clone(), w.active_editor(cx).unwrap()));
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close(&view, window, cx)));
    assert_eq!(rig.prompt(), None, "the other group still shows the text");
    assert_eq!(rig.groups(), [["a.txt"]]);
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "Xhello\n");

    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close(&view, window, cx)));
    assert_eq!(rig.prompt().as_deref(), Some("Save changes to a.txt?"));
    rig.answer("Cancel");
    assert_eq!(rig.tabs(), 1);
}

#[gpui_kit::test]
fn quit_asks_once_for_a_document_shown_twice(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    rig.cx.update(|_, cx| Workspace::on_quit(cx, |_| {}));
    rig.open("a.txt");
    rig.cx.dispatch_action(SplitAndMoveRight);
    rig.cx.simulate_keystrokes("cmd-\\");
    rig.type_text("X");
    rig.cx.dispatch_action(Quit);
    rig.until("the question", |r| r.prompt().is_some());
    assert_eq!(rig.prompt().as_deref(), Some("1 file with unsaved changes"));
}

#[gpui_kit::test]
fn the_session_brings_back_groups_tabs_caret_and_tool_windows(first: &mut TestAppContext, second: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let files = [("a.txt", "one\ntwo\nthree\n"), ("b.txt", "bee\n"), ("c.txt", "sea\n")];
    let mut a = rig(first, dir.path(), &files);
    a.open("a.txt");
    a.open("b.txt");
    a.open("c.txt");
    a.cx.dispatch_action(SplitAndMoveRight);
    a.open("a.txt");
    let view = a.ws.read_with(&a.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = view.read_with(&a.cx, |v, _| v.state.clone());
    a.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(5..5, cx)));
    a.cx.update(|_, cx| a.ws.update(cx, |w, cx| w.toggle_tool(ide_gpui::workspace::ToolId::Terminal, cx)));
    a.cx.update(|_, cx| Workspace::flush_recovery(cx));
    assert_eq!(
        a.groups(),
        [vec!["a.txt", "b.txt"], vec!["c.txt"]].map(|g| g.into_iter().map(String::from).collect::<Vec<_>>())
    );
    let _saved = a.session_file().expect("a session file");

    let mut b = rig(second, dir.path(), &files);
    b.until("the tabs", |r| r.groups().concat().len() == 3);
    b.until("the active tab", |r| r.active_name().as_deref() == Some("a.txt"));
    assert_eq!(b.groups(), a.groups());
    let caret = b.ws.read_with(&b.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).view_state(cx));
    assert_eq!((caret.anchor, caret.head), (5, 5));
    assert_eq!(b.ws.read_with(&b.cx, |w, _| w.open_tools().1), Some(ide_gpui::workspace::ToolId::Terminal));
    assert_eq!(b.ws.read_with(&b.cx, |w, cx| w.editors().read(cx).focused_group()), 0);
}

#[gpui_kit::test]
fn a_broken_session_file_is_ignored(first: &mut TestAppContext, second: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = rig(first, dir.path(), &[("a.txt", "one\n")]);
    a.open("a.txt");
    a.cx.update(|_, cx| Workspace::flush_recovery(cx));
    a.cx.executor().advance_clock(Duration::from_secs(1));
    a.cx.run_until_parked();
    let saved = a.session_file().expect("a session file");
    std::fs::write(&saved, b"{ not json").unwrap();
    let mut b = rig(second, dir.path(), &[("a.txt", "one\n")]);
    b.until("the project", |r| r.ws.read_with(&r.cx, |w, _| w.project().is_some()));
    b.cx.executor().advance_clock(Duration::from_secs(1));
    b.cx.run_until_parked();
    assert_eq!(b.tabs(), 0);
}

fn views(rig: &Rig) -> Vec<Entity<ide_gpui::editor::DocView>> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).shown())
}

fn texts(rig: &Rig) -> Vec<String> {
    views(rig).iter().map(|v| v.read_with(&rig.cx, |v, cx| v.text(cx))).collect()
}

fn type_in(rig: &mut Rig, which: usize, text: &str) {
    let state = views(rig)[which].read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
    rig.cx.run_until_parked();
}

fn undo_in(rig: &mut Rig, which: usize) {
    let state = views(rig)[which].read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        let handle = gpui_kit::Focusable::focus_handle(state.read(cx), cx);
        window.focus(&handle, cx);
    });
    rig.cx.dispatch_action(gpui_kit::component::input::Undo);
    rig.cx.run_until_parked();
}

fn split_open(rig: &mut Rig, name: &str) {
    rig.open(name);
    rig.cx.simulate_keystrokes("cmd-\\");
    rig.until("two live views", |r| views(r).len() == 2 && views(r)[0] != views(r)[1]);
}

fn same(rig: &mut Rig) {
    rig.until("equal texts", |r| {
        let t = texts(r);
        t[0] == t[1]
    });
}

#[gpui_kit::test]
fn a_file_in_two_groups_has_a_live_view_in_each(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    split_open(&mut rig, "a.txt");
    assert_eq!(rig.tabs(), 1);
    type_in(&mut rig, 1, "X");
    same(&mut rig);
    type_in(&mut rig, 0, "Y");
    same(&mut rig);
    assert_eq!(texts(&rig)[1], "XYhello\n");
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| area.update(cx, |a, cx| a.save_active(cx)));
    rig.until("saved", |r| std::fs::read_to_string(r.project.join("a.txt")).is_ok_and(|t| t == "XYhello\n"));
}

#[gpui_kit::test]
fn an_edit_moves_breakpoints_and_bookmarks_once_with_the_file_in_two_groups(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "one\ntwo\nthree\nfour\nfive\n")]);
    split_open(&mut rig, "a.txt");
    let file = rig.project.join("a.txt");
    let (breakpoints, bookmarks) = rig.ws.read_with(&rig.cx, |w, _| (w.breakpoints().clone(), w.bookmarks()));
    rig.cx.update(|_, cx| {
        breakpoints.update(cx, |b, cx| b.toggle(&file, 2, cx));
        bookmarks.update(cx, |b, cx| b.toggle(&file, 3, "four", None, cx));
    });
    for (view, at) in [(1, 3), (0, 4)] {
        type_in(&mut rig, view, "\n");
        same(&mut rig);
        let lines = |r: &Rig| {
            let points =
                breakpoints.read_with(&r.cx, |b, _| b.in_file(&file).iter().map(|b| b.line).collect::<Vec<_>>());
            (points, bookmarks.read_with(&r.cx, |b, _| b.lines_in(&file)))
        };
        assert_eq!(lines(&rig), (vec![at], vec![at + 1]), "after an edit in view {view}");
    }
}

#[gpui_kit::test]
fn fast_typing_in_both_views_ends_in_equal_texts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    split_open(&mut rig, "a.txt");
    for i in 0..20 {
        type_in(&mut rig, i % 2, &i.to_string());
    }
    same(&mut rig);
    rig.until("settled", |r| {
        views(r).iter().all(|v| v.read_with(&r.cx, |v, cx| v.sync_state(v.state.read(cx).text().len()) == Some(true)))
    });
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| area.update(cx, |a, cx| a.save_active(cx)));
    let want = texts(&rig)[0].clone();
    rig.until("the host has the same text", |r| {
        std::fs::read_to_string(r.project.join("a.txt")).is_ok_and(|t| t == want)
    });
}

#[gpui_kit::test]
fn undo_in_a_view_reverts_its_own_typing_in_both(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    split_open(&mut rig, "a.txt");
    type_in(&mut rig, 0, "A");
    same(&mut rig);
    undo_in(&mut rig, 0);
    same(&mut rig);
    assert_eq!(texts(&rig)[1], "hello\n");
    type_in(&mut rig, 1, "B");
    same(&mut rig);
    undo_in(&mut rig, 1);
    same(&mut rig);
    assert_eq!(texts(&rig)[0], "hello\n");
}

#[gpui_kit::test]
fn closing_either_view_with_unsaved_text_asks_once_and_the_other_keeps_the_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    split_open(&mut rig, "a.txt");
    type_in(&mut rig, 1, "X");
    same(&mut rig);
    rig.until("one recovery file", |r| r.recovery_files() == 1);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).dirty(cx).len()), 1);
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_active(window, cx)));
    assert_eq!(rig.prompt(), None);
    assert_eq!(rig.groups(), [["a.txt"]]);
    assert_eq!(texts(&rig), ["Xhello\n"]);
    type_in(&mut rig, 0, "Z");
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_active(window, cx)));
    assert_eq!(rig.prompt().as_deref(), Some("Save changes to a.txt?"));
    rig.answer("Cancel");
}

#[gpui_kit::test]
fn the_same_file_twice_comes_back_from_the_session_with_two_live_views(
    first: &mut TestAppContext,
    second: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = rig(first, dir.path(), &[("a.txt", "one\ntwo\n")]);
    split_open(&mut a, "a.txt");
    a.cx.update(|_, cx| Workspace::flush_recovery(cx));
    assert_eq!(a.groups(), [["a.txt"], ["a.txt"]]);
    let mut b = rig(second, dir.path(), &[("a.txt", "one\ntwo\n")]);
    b.until("two groups", |r| r.groups() == [["a.txt"], ["a.txt"]]);
    b.until("two live views", |r| views(r).len() == 2 && views(r)[0] != views(r)[1]);
    type_in(&mut b, 1, "Q");
    same(&mut b);
}

#[gpui_kit::test]
fn tool_window_sizes_come_back_with_the_session(first: &mut TestAppContext, second: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let files = [("a.txt", "one\n")];
    let mut a = rig(first, dir.path(), &files);
    a.open("a.txt");
    a.cx.update(|_, cx| a.ws.update(cx, |w, cx| w.toggle_tool(ide_gpui::workspace::ToolId::Terminal, cx)));
    a.cx.run_until_parked();
    let (_, bottom) = a.ws.read_with(&a.cx, |w, _| (w.splits().0.clone(), w.splits().1.clone()));
    a.cx.update(|window, cx| bottom.update(cx, |s, cx| s.resize_panel(1, gpui_kit::px(333.), window, cx)));
    a.cx.run_until_parked();
    a.cx.update(|_, cx| Workspace::flush_recovery(cx));
    let height = |r: &Rig| r.ws.read_with(&r.cx, |w, cx| f32::from(w.splits().1.read(cx).sizes()[1]));
    assert!((height(&a) - 333.).abs() < 2.);

    let mut b = rig(second, dir.path(), &files);
    b.until("the bottom tool", |r| r.ws.read_with(&r.cx, |w, _| w.open_tools().1).is_some());
    b.until("the height", |r| (height(r) - 333.).abs() < 2.);
}

fn type_in_frame(rig: &mut Rig, which: usize, text: &str) {
    let state = views(rig)[which].read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
}

fn dirty_count(rig: &Rig) -> usize {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).dirty(cx).len())
}

#[gpui_kit::test]
fn save_right_after_typing_in_the_sibling_keeps_the_last_keystroke(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    split_open(&mut rig, "a.txt");
    type_in_frame(&mut rig, 1, "A");
    type_in_frame(&mut rig, 1, "B");
    assert_eq!(dirty_count(&rig), 1, "the owner is dirty while the sibling has unsent edits");
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| area.update(cx, |a, cx| a.save_all(cx)));
    rig.until("both keystrokes saved", |r| {
        std::fs::read_to_string(r.project.join("a.txt")).is_ok_and(|t| t == "ABhello\n")
    });
}

#[gpui_kit::test]
fn close_and_quit_right_after_typing_in_the_sibling_ask_first(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    rig.cx.update(|_, cx| Workspace::on_quit(cx, |_| {}));
    split_open(&mut rig, "a.txt");
    type_in_frame(&mut rig, 1, "A");
    type_in_frame(&mut rig, 1, "B");
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let owner = views(&rig)[0].clone();
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_everywhere(&owner, window, cx)));
    assert_eq!(rig.prompt().as_deref(), Some("Save changes to a.txt?"));
    rig.answer("Cancel");
    type_in_frame(&mut rig, 1, "C");
    type_in_frame(&mut rig, 1, "D");
    rig.cx.dispatch_action(Quit);
    rig.until("the question", |r| r.prompt().is_some());
    rig.answer("Cancel");
}

#[gpui_kit::test]
fn closing_the_second_view_before_the_host_answers_keeps_its_typing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    split_open(&mut rig, "a.txt");
    let state = views(&rig)[1].read_with(&rig.cx, |v, _| v.state.clone());
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| s.insert("X".to_owned(), window, cx));
        area.update(cx, |a, cx| a.close_active(window, cx));
    });
    rig.cx.run_until_parked();
    rig.until("the owner has the text", |r| texts(r) == ["Xhello\n"]);
    type_in(&mut rig, 0, "Y");
    rig.until("settled", |r| {
        views(r).iter().all(|v| v.read_with(&r.cx, |v, cx| v.sync_state(v.state.read(cx).text().len()) == Some(true)))
    });
    rig.cx.update(|_, cx| area.update(cx, |a, cx| a.save_active(cx)));
    rig.until("the host has both", |r| {
        std::fs::read_to_string(r.project.join("a.txt")).is_ok_and(|t| t == "XYhello\n")
    });
}

#[gpui_kit::test]
fn a_jump_in_the_second_view_leaves_the_caret_of_the_first(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "one\ntwo\nthree\n")]);
    split_open(&mut rig, "a.txt");
    let file = rig.project.join("a.txt");
    rig.cx
        .update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, Some(ide_core::Pos::new(2, 0)), window, cx)));
    rig.cx.run_until_parked();
    let at = |rig: &Rig, i: usize| views(rig)[i].read_with(&rig.cx, |v, cx| v.state.read(cx).selected_range());
    assert_eq!(at(&rig, 1), 8..8);
    assert_eq!(at(&rig, 0), 0..0);
}

#[gpui_kit::test]
fn a_new_split_starts_at_the_caret_of_the_first_view(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "one\ntwo\nthree\n")]);
    rig.open("a.txt");
    let first = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = first.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(5..5, cx)));
    rig.cx.simulate_keystrokes("cmd-\\");
    rig.until("the second view", |r| r.ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v != first)));
    let caret = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).view_state(cx));
    assert_eq!((caret.anchor, caret.head), (5, 5));
}

struct Blank;

impl gpui_kit::Render for Blank {
    fn render(&mut self, _: &mut gpui_kit::Window, _: &mut gpui_kit::Context<Self>) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
    }
}

#[gpui_kit::test]
fn close_tab_closes_the_view_tab_in_front_not_the_file_under_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    rig.open("a.txt");
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| {
        area.update(cx, |a, cx| {
            a.open_extra("bytecode", "Bytecode", "code", |cx| cx.new(|_| Blank).into(), cx);
        })
    });
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_active(window, cx)));
    assert!(area.read_with(&rig.cx, |a, _| a.extra_keys().is_empty()));
    assert_eq!(rig.groups(), [["a.txt"]]);
}
