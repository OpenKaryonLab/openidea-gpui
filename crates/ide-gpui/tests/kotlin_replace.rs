//! Replace Deprecated Usages: the preview lists the usages, one is unchecked, one needs review, the rest are applied with
//! their imports, and one undo restores every file.

mod common;

use common::rig_with;
use gpui_kit::{AppContext, Entity, TestAppContext};
use ide_core::{Pos, Range};
use ide_gpui::kotlin_replace;
use ide_gpui::workspace::Workspace;
use ide_lsp::{ReplaceScan, ReplaceUsage};
use std::path::Path;

fn usage(path: &Path, text: &str, line: u32, old: &str, new: &str, review: Option<&str>) -> ReplaceUsage {
    let row = text.lines().nth(line as usize).unwrap();
    let col = row.find(old).unwrap() as u32;
    let range = Range::new(Pos::new(line, col), Pos::new(line, col + old.len() as u32));
    ReplaceUsage {
        path: path.into(),
        range,
        old: old.into(),
        new: if review.is_some() { String::new() } else { new.into() },
        before: row.into(),
        after: row.replace(old, new),
        review: review.map(str::to_owned),
    }
}

fn active_text(ws: &Entity<Workspace>, cx: &impl AppContext) -> Option<String> {
    ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).text(cx)))
}

/// Undo removes a file before it writes it again, so it may be missing for a moment.
fn on_disk(path: &Path, text: &str) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| t == text)
}

#[gpui_kit::test]
fn one_usage_is_unchecked_the_rest_are_replaced_with_their_imports_and_one_undo_restores_every_file(
    cx: &mut TestAppContext,
) {
    const A: &str = "package app\n\nimport lib.old\n\nval a = old(1)\nval b = old(2)\nval c = ::old\n";
    const B: &str = "package app\n\nimport lib.old\n\nval d = old(3)\n";
    const C: &str = "package app\n\nval e = 1\n";
    let mut rig = rig_with(cx, &[("A.kt", A.as_bytes()), ("B.kt", B.as_bytes()), ("C.kt", C.as_bytes())]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let project = rig.project();
    let (a, b, c) = (project.join("A.kt"), project.join("B.kt"), project.join("C.kt"));

    // The editor that is open is not the first affected file.
    rig.cx.update(|window, cx| rig.ws.update(cx, |ws, cx| ws.open_file(c, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));

    // As a user has it: the editor has the focus when the preview opens.
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("the open editor");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));

    // Text typed before the migration stays undoable after it.
    rig.cx.simulate_keystrokes("x");
    rig.cx.run_until_parked();
    let typed = format!("x{C}");
    rig.until("the typed text", |cx| active_text(&ws, cx).as_deref() == Some(typed.as_str()));

    let scan = ReplaceScan {
        name: "old".into(),
        expression: "fresh(n)".into(),
        imports: vec!["lib.fresh".into()],
        usages: vec![
            usage(&a, A, 4, "old(1)", "fresh(1)", None),
            usage(&a, A, 5, "old(2)", "fresh(2)", None),
            usage(&a, A, 6, "old", "fresh", Some("A callable reference")),
            usage(&b, B, 4, "old(3)", "fresh(3)", None),
        ],
        incomplete: false,
        in_libraries: 0,
    };
    rig.cx.update(|window, cx| rig.ws.update(cx, |ws, cx| kotlin_replace::preview(ws, scan, window, cx)));
    rig.cx.run_until_parked();

    // The dialog has the focus: Down selects the second row, Space unchecks it, Enter applies.
    rig.cx.simulate_keystrokes("down space enter");
    rig.cx.run_until_parked();
    let done_a = "package app\n\nimport lib.fresh\nimport lib.old\n\nval a = fresh(1)\nval b = old(2)\nval c = ::old\n";
    let done_b = "package app\n\nimport lib.fresh\n\nval d = fresh(3)\n";
    rig.until("the first affected file", |_| on_disk(&a, done_a));
    rig.until("the second file", |_| on_disk(&b, done_b));
    // The editor has heard of the refactoring and the dialog is gone: now Undo goes to the host.
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("the editor");
    rig.until("the refactoring and the closed dialog", |cx| {
        cx.debug_bounds("edit-preview").is_none() && view.read_with(cx, |v, _| v.refactoring())
    });

    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo of the second file", |_| on_disk(&b, B));
    rig.until("the undo of the first file", |_| on_disk(&a, A));
    // The typing is still there, and a second Undo takes it away.
    rig.until("the host undo to finish", |cx| view.read_with(cx, |v, _| !v.refactoring()));
    assert_eq!(active_text(&ws, &rig.cx).as_deref(), Some(typed.as_str()));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the typing undone", |cx| active_text(&ws, cx).as_deref() == Some(C));
}
