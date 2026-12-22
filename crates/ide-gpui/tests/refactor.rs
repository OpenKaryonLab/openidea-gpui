//! A refactoring over several files is one undo step, as the web does through the host's history.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_core::{FileEdit, Pos, Range, TextEdit, WorkspaceEdit};
use ide_gpui::editor::DocView;
use ide_host::ops;

fn files(list: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static [u8])> {
    list.iter().map(|(n, t)| (*n, t.as_bytes())).collect()
}

fn open(rig: &mut Rig, name: &str, tabs: usize) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == tabs));
    rig.cx.run_until_parked();
}

fn views(rig: &Rig) -> Vec<Entity<DocView>> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().to_vec())
}

fn texts(rig: &Rig) -> Vec<String> {
    views(rig).iter().map(|v| v.read_with(&rig.cx, |v, cx| v.text(cx))).collect()
}

fn wait_for(rig: &mut Rig, what: &str, want: [&str; 2]) {
    let list = views(rig);
    rig.until(what, |cx| list.iter().zip(want).all(|(v, w)| v.read_with(cx, |v, cx| v.text(cx) == w)));
}

fn edit(path: std::path::PathBuf, at: Vec<(u32, u32)>) -> FileEdit {
    let edits = at
        .into_iter()
        .map(|(l, c)| TextEdit { range: Range::new(Pos::new(l, c), Pos::new(l, c + 5)), new_text: "world".into() })
        .collect();
    FileEdit::Edit { path: path.into(), edits, version: None }
}

fn refactor_two(rig: &mut Rig) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(rig, "a.txt", 1);
    open(rig, "b.txt", 2);
    let p = rig.project();
    let workspace_edit = WorkspaceEdit {
        files: vec![edit(p.join("a.txt"), vec![(0, 0), (1, 0)]), edit(p.join("b.txt"), vec![(0, 0)])],
        preconditions: Vec::new(),
    };
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, move |host, w| async move { ops::lsp::apply_workspace_edit(&host, &w, workspace_edit).await })
    });
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(task.await)).detach());
    wait_for(rig, "the refactoring", ["world\nworld\n", "world\n"]);
    let list = views(rig);
    rig.until("the host to announce it", |cx| list.iter().all(|v| v.read_with(cx, |v, _| v.refactoring())));
}

#[gpui_kit::test]
fn typing_after_a_refactoring_makes_undo_an_ordinary_one(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\nhello\n"), ("b.txt", "hello\n")]));
    refactor_two(&mut rig);
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "x backspace cmd-z" } else { "x backspace ctrl-z" });
    rig.cx.run_until_parked();
    assert_eq!(texts(&rig), ["world\nworld\n", "xworld\n"]);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(texts(&rig), ["world\nworld\n", "world\n"]);
}

#[gpui_kit::test]
fn undo_after_a_refactoring_reverts_every_file_in_one_step(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\nhello\n"), ("b.txt", "hello\n"), ("c.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    open(&mut rig, "b.txt", 2);
    let p = rig.project();
    let workspace_edit = WorkspaceEdit {
        files: vec![
            edit(p.join("a.txt"), vec![(0, 0), (1, 0)]),
            edit(p.join("b.txt"), vec![(0, 0)]),
            edit(p.join("c.txt"), vec![(0, 0)]),
        ],
        preconditions: Vec::new(),
    };
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, move |host, w| async move { ops::lsp::apply_workspace_edit(&host, &w, workspace_edit).await })
    });
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(task.await)).detach());
    wait_for(&mut rig, "the refactoring", ["world\nworld\n", "world\n"]);
    let list = views(&rig);
    rig.until("the host to announce it", |cx| list.iter().all(|v| v.read_with(cx, |v, _| v.refactoring())));

    rig.cx.simulate_keystrokes(common::UNDO);
    wait_for(&mut rig, "the undo", ["hello\nhello\n", "hello\n"]);
    assert_eq!(std::fs::read_to_string(p.join("c.txt")).unwrap(), "hello\n");

    rig.until("the host to finish", |cx| list.iter().all(|v| v.read_with(cx, |v, _| !v.refactoring())));
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-shift-z" } else { "ctrl-y" });
    wait_for(&mut rig, "the redo", ["world\nworld\n", "world\n"]);
    assert_eq!(std::fs::read_to_string(p.join("c.txt")).unwrap(), "world\n");
    assert_eq!(texts(&rig).len(), 2);
}

#[gpui_kit::test]
fn a_refused_host_undo_gives_cmd_z_back_to_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\nhello\n"), ("b.txt", "hello\n")]));
    refactor_two(&mut rig);
    rig.cx.simulate_keystrokes("x");
    rig.cx.run_until_parked();
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| editors.update(cx, |e, cx| e.activate(0, cx)));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let a = views(&rig)[0].clone();
    assert!(a.read_with(&rig.cx, |v, _| v.refactoring()));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the refusal", |cx| a.read_with(cx, |v, _| !v.refactoring()));
    assert_eq!(texts(&rig), ["world\nworld\n", "xworld\n"]);
}

fn run_edit(rig: &mut Rig, edit: WorkspaceEdit) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, move |host, w| async move { ops::lsp::apply_workspace_edit(&host, &w, edit).await })
    });
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(task.await)).detach());
}

fn nothing(path: std::path::PathBuf) -> FileEdit {
    let at = TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 0)), new_text: String::new() };
    FileEdit::Edit { path: path.into(), edits: vec![at], version: None }
}

fn focus_editor(rig: &mut Rig, view: &Entity<DocView>) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
}

#[gpui_kit::test]
fn a_refactoring_that_leaves_the_text_alone_takes_no_undo_step_of_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n"), ("b.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    let a = views(&rig)[0].clone();
    focus_editor(&mut rig, &a);
    let p = rig.project();
    let text = |rig: &Rig| a.read_with(&rig.cx, |v, cx| v.text(cx));
    // Windows can report a file missing for a moment while it is being replaced.
    let on_disk = |name: &str| std::fs::read_to_string(p.join(name)).ok();

    run_edit(&mut rig, WorkspaceEdit { files: vec![edit(p.join("a.txt"), vec![(0, 0)])], preconditions: Vec::new() });
    rig.until("the first refactoring", |cx| a.read_with(cx, |v, cx| v.text(cx) == "world\n" && v.refactoring()));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("its undo", |cx| a.read_with(cx, |v, cx| v.text(cx) == "hello\n" && !v.refactoring()));

    rig.cx.simulate_keystrokes("x");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "xhello\n");
    let other = WorkspaceEdit {
        files: vec![nothing(p.join("a.txt")), edit(p.join("b.txt"), vec![(0, 0)])],
        preconditions: Vec::new(),
    };
    run_edit(&mut rig, other);
    rig.until("the second refactoring", |cx| {
        on_disk("b.txt").as_deref() == Some("world\n") && a.read_with(cx, |v, _| v.refactoring())
    });
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("its undo", |cx| {
        on_disk("b.txt").as_deref() == Some("hello\n") && a.read_with(cx, |v, _| !v.refactoring())
    });
    assert_eq!(text(&rig), "xhello\n");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the typing undone", |cx| a.read_with(cx, |v, cx| v.text(cx) == "hello\n"));
}

#[gpui_kit::test]
fn a_refactoring_of_a_file_in_two_groups_is_undone_in_both_views(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    rig.cx.simulate_keystrokes("cmd-\\");
    let ws = rig.ws.clone();
    let shown = move |cx: &gpui_kit::VisualTestContext| ws.read_with(cx, |w, cx| w.editors().read(cx).shown());
    rig.until("two views", |cx| shown(cx).len() == 2);
    let p = rig.project();
    run_edit(&mut rig, WorkspaceEdit { files: vec![edit(p.join("a.txt"), vec![(0, 0)])], preconditions: Vec::new() });
    rig.until("both views changed", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.text(cx) == "world\n")));
    rig.until("the host to announce it", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, _| v.refactoring())));
    let first = shown(&rig.cx)[0].clone();
    focus_editor(&mut rig, &first);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("both views restored", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.text(cx) == "hello\n")));
    // The host's answer ends the pause of every view's history; a letter typed before it would not be recorded.
    rig.until("the pause to end", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, _| !v.refactoring())));
    rig.cx.simulate_keystrokes("x");
    rig.until("the typing in both", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.text(cx) == "xhello\n")));
    rig.until("the typing synced", |cx| {
        shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.sync_state(v.state.read(cx).text().len()) == Some(true)))
    });
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("only the typing undone", |cx| {
        shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.text(cx) == "hello\n"))
    });
}
