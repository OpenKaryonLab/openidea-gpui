//! Refactorings jdtls leaves to its client: Move asks for the destination, confirms the problems the server found and
//! applies its edit; one it refuses says so.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::{Entity, TestAppContext};
use ide_core::{FileEdit, IpcPath, Pos, Range, TextEdit, WorkspaceEdit};
use ide_gpui::editor::DocView;
use ide_gpui::javamove::Move;
use ide_lsp::types::{ProblemSeverity, RefactoringProblem, ServerRefactored};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// `moved.fk` open: the server offers a move of a nested type and an Inline Method it refuses.
fn open(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    let (mut rig, _) = rig_fake(cx, &[("moved.fk", b"class A\n")]);
    let file = rig.project().join("moved.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    (rig, view)
}

fn choose(rig: &mut Rig, view: &Entity<DocView>, title: &'static str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let fixes = state.read_with(&rig.cx, |s, _| s.lsp().code_action_providers[0].clone());
    let found = Rc::new(RefCell::new(None));
    let executor = rig.cx.executor();
    rig.until("the action", |cx| {
        executor.advance_clock(Duration::from_millis(100));
        let (fixes, state, into) = (fixes.clone(), state.clone(), found.clone());
        cx.update(|window, cx| {
            let asked = fixes.code_actions(state, 0..0, window, cx);
            cx.spawn(async move |_| {
                let listed = asked.await.unwrap_or_default().into_iter().find(|a| a.title == title);
                into.borrow_mut().get_or_insert_with(|| listed);
            })
            .detach();
        });
        cx.run_until_parked();
        let ready = found.borrow().as_ref().is_some_and(|a: &Option<_>| a.is_some());
        if !ready {
            *found.borrow_mut() = None;
        }
        ready
    });
    let action = found.borrow_mut().take().flatten().unwrap();
    rig.cx.update(|window, cx| fixes.perform_code_action(state, action, false, window, cx).detach());
}

#[gpui_kit::test]
fn moving_a_nested_type_asks_where_to(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    choose(&mut rig, &view, "Move...");
    let (ws, executor) = (rig.ws.clone(), rig.cx.executor());
    let list = move |cx: &gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| Some(w.chooser().read(cx)).filter(|c| c.is_open()).map(|c| c.labels()))
    };
    rig.until("the destinations", |cx| {
        executor.advance_clock(Duration::from_millis(50));
        list(cx).is_some()
    });
    assert_eq!(list(&rig.cx).unwrap(), ["Move Line to a new file", "Move Line to another class"]);
}

#[gpui_kit::test]
fn a_move_confirms_its_problems_and_applies_its_edit(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    let answer = |rig: &mut Rig, answer: ServerRefactored| {
        rig.cx.update(|window, cx| {
            view.update(cx, |v, cx| v.java_move_answer(Move::new("moveResource", &Value::Null), answer, window, cx))
        });
        rig.cx.run_until_parked();
    };
    let problem = |severity| vec![RefactoringProblem { severity, message: "'a' is not visible".into() }];
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());

    let warned =
        ServerRefactored { problems: problem(ProblemSeverity::Warning), edit: None, confirmation: Some("t".into()) };
    answer(&mut rig, warned);
    overlay.read_with(&rig.cx, |o, _| {
        assert_eq!((o.title(), o.body()), (Some("Problems Detected"), Some("'a' is not visible")));
        assert_eq!(o.labels(), ["Continue", "Cancel"]);
    });
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));

    answer(&mut rig, ServerRefactored { problems: problem(ProblemSeverity::Fatal), edit: None, confirmation: None });
    let said = overlay.read_with(&rig.cx, |o, _| o.notice().map(|(_, text)| text.clone()));
    assert_eq!(said.as_deref(), Some("Cannot move: 'a' is not visible"));

    let start = Range { start: Pos::new(0, 0), end: Pos::new(0, 0) };
    let edit = WorkspaceEdit {
        files: vec![FileEdit::Edit {
            path: IpcPath(rig.project().join("moved.fk")),
            edits: vec![TextEdit { range: start, new_text: "package shop;\n".into() }],
            version: None,
        }],
        ..Default::default()
    };
    answer(&mut rig, ServerRefactored { problems: Vec::new(), edit: Some(edit), confirmation: None });
    rig.until("the edit", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "package shop;\nclass A\n");
}

/// The tab follows the file, and undo and redo there take the file and the tab along.
#[gpui_kit::test]
fn the_tab_follows_a_moved_file_through_undo_and_redo(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    let (from, to) = (rig.project().join("moved.fk"), rig.project().join("shop/moved.fk"));
    let start = Range { start: Pos::new(0, 0), end: Pos::new(0, 0) };
    let edit = WorkspaceEdit {
        files: vec![
            FileEdit::Edit {
                path: IpcPath(from.clone()),
                edits: vec![TextEdit { range: start, new_text: "package shop;\n".into() }],
                version: None,
            },
            FileEdit::Rename { from: IpcPath(from.clone()), to: IpcPath(to.clone()) },
        ],
        ..Default::default()
    };
    let answer = ServerRefactored { problems: Vec::new(), edit: Some(edit), confirmation: None };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.java_move_answer(Move::new("moveResource", &Value::Null), answer, window, cx))
    });
    let (ws, executor) = (rig.ws.clone(), rig.cx.executor());
    let shown = |rig: &mut Rig, path: &std::path::Path, text: &str| {
        rig.until("the tab of the file", |cx| {
            executor.advance_clock(Duration::from_millis(50));
            ws.read_with(cx, |w, cx| {
                let tabs = w.editors().read(cx).tabs();
                let active = w.active_editor(cx);
                tabs.len() == 1 && active.is_some_and(|v| v.read(cx).path == path && v.read(cx).text(cx) == text)
            })
        });
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        rig.cx.run_until_parked();
    };
    shown(&mut rig, &to, "package shop;\nclass A\n");
    rig.cx.dispatch_action(gpui_kit::component::input::Undo);
    shown(&mut rig, &from, "class A\n");
    assert!(!to.exists());
    rig.cx.dispatch_action(gpui_kit::component::input::Redo);
    shown(&mut rig, &to, "package shop;\nclass A\n");
    assert!(!from.exists());
}

#[gpui_kit::test]
fn a_refactoring_the_server_refuses_says_so(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    choose(&mut rig, &view, "Inline Method");
    let (overlay, executor) = (rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone()), rig.cx.executor());
    let said = "Cannot apply \u{201c}Inline Method\u{201d}: nothing to change";
    rig.until("the reason", |cx| {
        executor.advance_clock(Duration::from_millis(50));
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|(_, text)| text == said))
    });
}
