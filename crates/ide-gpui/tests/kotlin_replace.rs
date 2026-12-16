//! Replace Deprecated Usages: the preview lists the usages, one is unchecked, the rest are applied and one undo
//! restores every file.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{AppContext, Entity, Modifiers, TestAppContext};
use ide_core::{Pos, Range};
use ide_gpui::kotlin_replace;
use ide_gpui::workspace::Workspace;
use ide_lsp::{ReplaceScan, ReplaceUsage};
use std::path::Path;

fn usage(path: &Path, text: &str, line: u32, old: &str, new: &str) -> ReplaceUsage {
    let row = text.lines().nth(line as usize).unwrap();
    let col = row.find(old).unwrap() as u32;
    let range = Range::new(Pos::new(line, col), Pos::new(line, col + old.len() as u32));
    ReplaceUsage {
        path: path.into(),
        range,
        old: old.into(),
        new: new.into(),
        before: row.into(),
        after: row.replace(old, new),
        review: None,
    }
}

fn click(rig: &mut Rig, selector: &'static str) {
    let bounds = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
    rig.cx.simulate_click(bounds.center(), Modifiers::default());
    rig.cx.run_until_parked();
}

fn first_text(ws: &Entity<Workspace>, cx: &impl AppContext) -> Option<String> {
    ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().first().map(|v| v.read(cx).text(cx)))
}

#[gpui_kit::test]
fn one_usage_is_unchecked_the_rest_are_replaced_and_one_undo_restores_every_file(cx: &mut TestAppContext) {
    const A: &str = "package app\n\nval a = old(1)\nval b = old(2)\n";
    const B: &str = "package app\n\nval c = old(3)\n";
    let mut rig = rig_with(cx, &[("A.kt", A.as_bytes()), ("B.kt", B.as_bytes())]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let project = rig.project();
    let (a, b) = (project.join("A.kt"), project.join("B.kt"));
    let scan = ReplaceScan {
        name: "old".into(),
        expression: "fresh(n)".into(),
        imports: Vec::new(),
        usages: vec![
            usage(&a, A, 2, "old(1)", "fresh(1)"),
            usage(&a, A, 3, "old(2)", "fresh(2)"),
            usage(&b, B, 2, "old(3)", "fresh(3)"),
        ],
        incomplete: false,
        in_libraries: 0,
    };
    rig.cx.update(|window, cx| rig.ws.update(cx, |ws, cx| kotlin_replace::preview(ws, scan, window, cx)));
    rig.cx.run_until_parked();

    click(&mut rig, "edit-preview-check-1");
    click(&mut rig, "edit-preview-apply");
    let done = "package app\n\nval a = fresh(1)\nval b = old(2)\n";
    let ws = rig.ws.clone();
    rig.until("the first file", |cx| first_text(&ws, cx).as_deref() == Some(done));
    rig.until("the second file", |_| std::fs::read_to_string(&b).unwrap() == "package app\n\nval c = fresh(3)\n");

    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo", |_| std::fs::read_to_string(&b).unwrap() == B);
    rig.until("the first file back", |cx| first_text(&ws, cx).as_deref() == Some(A));
}
