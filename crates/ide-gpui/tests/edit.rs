//! Editing commands through the real keys of the web keymap.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;

fn files(list: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static [u8])> {
    list.iter().map(|(n, t)| (*n, t.as_bytes())).collect()
}

fn open(rig: &mut Rig, name: &str) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
}

fn view(rig: &Rig) -> Entity<DocView> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

fn text(rig: &Rig) -> String {
    view(rig).read_with(&rig.cx, |v, cx| v.text(cx))
}

fn select(rig: &mut Rig, range: std::ops::Range<usize>) {
    let state = view(rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(range, cx)));
}

fn selected(rig: &Rig) -> std::ops::Range<usize> {
    view(rig).read_with(&rig.cx, |v, cx| v.state.read(cx).selected_range())
}

fn press(rig: &mut Rig, keys: &str) {
    rig.cx.simulate_keystrokes(keys);
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn cmd_d_duplicates_the_line_and_undo_is_one_step(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    press(&mut rig, "cmd-d");
    assert_eq!(text(&rig), "ab\nab\ncd\n");
    assert_eq!(selected(&rig), 4..4);
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "ab\ncd\n");
}

#[gpui_kit::test]
fn cmd_backspace_deletes_the_line(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\nef\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 4..4);
    press(&mut rig, "cmd-backspace");
    assert_eq!(text(&rig), "ab\nef\n");
    assert_eq!(selected(&rig), 3..3);
}

#[gpui_kit::test]
fn alt_shift_down_moves_the_line_with_the_caret(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\nef\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    press(&mut rig, "alt-shift-down");
    assert_eq!(text(&rig), "cd\nab\nef\n");
    assert_eq!(selected(&rig), 4..4);
    press(&mut rig, "alt-shift-up");
    assert_eq!(text(&rig), "ab\ncd\nef\n");
}

#[gpui_kit::test]
fn cmd_slash_comments_with_the_token_of_the_language(cx: &mut TestAppContext) {
    let mut rust = rig_with(cx, &files(&[("a.rs", "ab\ncd\n")]));
    open(&mut rust, "a.rs");
    select(&mut rust, 0..4);
    press(&mut rust, "cmd-/");
    assert_eq!(text(&rust), "//ab\n//cd\n");
    press(&mut rust, "cmd-/");
    assert_eq!(text(&rust), "ab\ncd\n");
}

#[gpui_kit::test]
fn cmd_brackets_no_longer_indent(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 0..0);
    press(&mut rig, "cmd-] cmd-[");
    assert_eq!(text(&rig), "ab\n");
}

#[gpui_kit::test]
fn ctrl_g_adds_the_next_occurrence(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "foo bar foo\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    press(&mut rig, "ctrl-g");
    assert_eq!(selected(&rig), 0..3);
    press(&mut rig, "ctrl-g");
    rig.cx.simulate_input("X");
    assert_eq!(text(&rig), "X bar X\n");
}

#[gpui_kit::test]
fn shift_f6_renames_and_f2_does_not(cx: &mut TestAppContext) {
    use ide_gpui::lsp::RenameSymbol;
    let mut rig = rig_with(cx, &files(&[("a.rs", "foo\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    let keys: Vec<String> = rig.cx.update(|_, cx| {
        cx.key_bindings().borrow().bindings_for_action(&RenameSymbol).map(|b| format!("{:?}", b.keystrokes())).collect()
    });
    assert!(keys.iter().any(|k| k.contains("f6")), "{keys:?}");
    assert!(!keys.iter().any(|k| k.contains("f2")), "{keys:?}");
}

#[gpui_kit::test]
fn typing_a_bracket_over_a_selection_surrounds_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "let x = abc;\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 8..11);
    rig.cx.simulate_input("(");
    assert_eq!(text(&rig), "let x = (abc);\n");
    assert_eq!(selected(&rig), 9..12);
}

#[gpui_kit::test]
fn tab_steps_out_of_an_auto_closed_pair(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "f\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    rig.cx.simulate_input("(");
    assert_eq!(text(&rig), "f()\n");
    press(&mut rig, "tab");
    assert_eq!(text(&rig), "f()\n");
    assert_eq!(selected(&rig), 3..3);
}

#[gpui_kit::test]
fn the_import_block_opens_folded(cx: &mut TestAppContext) {
    let src = "use std::{\n    fmt,\n    io,\n};\n\nfn main() {}\n";
    let mut rig = rig_with(cx, &files(&[("a.rs", src)]));
    open(&mut rig, "a.rs");
    rig.cx.run_until_parked();
    let folded = view(&rig).read_with(&rig.cx, |v, cx| v.state.read(cx).display_map().is_folded_at(0));
    assert!(folded);
}

#[gpui_kit::test]
fn a_folded_brace_block_takes_its_closing_line_along(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "fn main() {\n    let x = 1;\n}\n")]));
    open(&mut rig, "a.rs");
    rig.cx.run_until_parked();
    let ends = view(&rig).read_with(&rig.cx, |v, cx| {
        v.state.read(cx).fold_candidates().iter().map(|f| (f.start_line, f.end_line)).collect::<Vec<_>>()
    });
    assert_eq!(ends, [(0, 3)]);
}

#[gpui_kit::test]
fn a_run_of_single_line_imports_opens_folded(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "use std::io;\nuse std::fmt;\n\nfn main() {\n    let x = 1;\n}\n")]));
    open(&mut rig, "a.rs");
    rig.cx.run_until_parked();
    assert!(view(&rig).read_with(&rig.cx, |v, cx| v.state.read(cx).display_map().is_folded_at(0)));
}

fn carets(rig: &Rig) -> Vec<std::ops::Range<usize>> {
    view(rig).read_with(&rig.cx, |v, cx| v.state.read(cx).selections().into_iter().map(|(r, _)| r).collect())
}

fn set_carets(rig: &mut Rig, list: &[std::ops::Range<usize>]) {
    let state = view(rig).read_with(&rig.cx, |v, _| v.state.clone());
    let list: Vec<_> = list.iter().cloned().map(|r| (r, false)).collect();
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selections(&list, cx)));
}

#[gpui_kit::test]
fn commands_work_on_every_caret_and_undo_in_one_step(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\nef\n")]));
    open(&mut rig, "a.rs");
    set_carets(&mut rig, &[1..1, 7..7]);
    press(&mut rig, "cmd-d");
    assert_eq!(text(&rig), "ab\nab\ncd\nef\nef\n");
    assert_eq!(carets(&rig).len(), 2);
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "ab\ncd\nef\n");
    assert_eq!(carets(&rig).len(), 2, "undo restores both carets");
    press(&mut rig, "cmd-/");
    assert_eq!(text(&rig), "//ab\ncd\n//ef\n");
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "ab\ncd\nef\n");
    press(&mut rig, "cmd-backspace");
    assert_eq!(text(&rig), "cd\n");
}

#[gpui_kit::test]
fn alt_shift_down_moves_the_lines_of_every_caret(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\nef\ngh\n")]));
    open(&mut rig, "a.rs");
    set_carets(&mut rig, &[1..1, 7..7]);
    press(&mut rig, "alt-shift-down");
    assert_eq!(text(&rig), "cd\nab\ngh\nef\n");
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "ab\ncd\nef\ngh\n");
}

#[gpui_kit::test]
fn typing_an_opening_bracket_wraps_every_selection(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab cd\n")]));
    open(&mut rig, "a.rs");
    set_carets(&mut rig, &[0..2, 3..5]);
    rig.cx.simulate_input("(");
    assert_eq!(text(&rig), "(ab) (cd)\n");
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "ab cd\n");
}

#[gpui_kit::test]
fn ctrl_shift_g_unselects_the_last_occurrence(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "foo foo foo\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    press(&mut rig, "ctrl-g ctrl-g ctrl-g");
    assert_eq!(carets(&rig).len(), 3);
    press(&mut rig, "ctrl-shift-g");
    assert_eq!(carets(&rig).len(), 2);
    assert_eq!(selected(&rig), 4..7);
    press(&mut rig, "ctrl-shift-g ctrl-shift-g");
    assert_eq!(selected(&rig), 3..3);
}

#[gpui_kit::test]
fn column_mode_shift_arrows_make_a_block(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "abcd\nabcd\nabcd\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    press(&mut rig, "cmd-shift-8 shift-down shift-down shift-right");
    let mut list = carets(&rig);
    list.sort_by_key(|r| r.start);
    assert_eq!(list, vec![1..2, 6..7, 11..12]);
    rig.cx.simulate_input("X");
    assert_eq!(text(&rig), "aXcd\naXcd\naXcd\n");
}

#[gpui_kit::test]
fn column_mode_survives_deleting_the_lines_of_the_block(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "abcd\nabcd\nabcd\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    press(&mut rig, "cmd-shift-8 shift-down shift-down cmd-backspace shift-right");
    assert_eq!(text(&rig), "");
}

#[gpui_kit::test]
fn double_alt_then_up_adds_a_caret_above(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let mut rig = rig_with(cx, &files(&[("a.rs", "abcd\nabcd\nabcd\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 11..11);
    let alt = Modifiers { alt: true, ..Default::default() };
    rig.cx.simulate_modifiers_change(alt);
    rig.cx.simulate_modifiers_change(Modifiers::none());
    rig.cx.simulate_modifiers_change(alt);
    press(&mut rig, "alt-up");
    assert_eq!(carets(&rig).len(), 2);
    assert!(carets(&rig).contains(&(6..6)));
    rig.cx.simulate_modifiers_change(Modifiers::none());
}

#[gpui_kit::test]
fn alt_shift_click_adds_and_removes_a_caret(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point, px};
    let mut rig = rig_with(cx, &files(&[("a.rs", "abcdefghijkl\nabcdefghijkl\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    rig.cx.run_until_parked();
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    let bounds = state.read_with(&rig.cx, |s, _| s.row_bounds(1)).expect("laid out");
    let at = point(bounds.origin.x + px(120.), bounds.origin.y + bounds.size.height / 2.);
    let m = Modifiers { alt: true, shift: true, ..Default::default() };
    rig.cx.simulate_mouse_down(at, MouseButton::Left, m);
    rig.cx.simulate_mouse_up(at, MouseButton::Left, m);
    assert_eq!(carets(&rig).len(), 2);
    rig.cx.simulate_mouse_down(at, MouseButton::Left, m);
    rig.cx.simulate_mouse_up(at, MouseButton::Left, m);
    assert_eq!(carets(&rig).len(), 1, "a second click removes it");
}

#[gpui_kit::test]
fn the_context_menu_lists_the_web_items_in_order_and_each_can_run(cx: &mut TestAppContext) {
    use ide_gpui::ctxmenu::{Entry, entries};
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\n")]));
    open(&mut rig, "a.rs");
    let labels = |list: &[Entry]| list.iter().map(|e| e.label().unwrap_or("-")).collect::<Vec<_>>().join("|");
    assert_eq!(
        labels(&entries(true, false, false)),
        "Show Context Actions|-|Cut|Copy|Paste|Copy / Paste Special|Column Selection Mode|-|Find in Files\u{2026}|Find Usages|Go To|-|Folding|-|Rename\u{2026}|Refactor|Generate\u{2026}|-|Split Right|Local History|Git"
    );
    assert_eq!(
        labels(&entries(false, false, false)),
        "Show Context Actions|-|Paste|Copy / Paste Special|Column Selection Mode|-|Find Usages|Go To|-|Folding|-|Rename\u{2026}|Refactor|Generate\u{2026}|-|Split Right|Local History|Git"
    );
    fn leaves(list: Vec<Entry>, out: &mut Vec<Box<dyn gpui_kit::Action>>) {
        for e in list {
            match e {
                Entry::Item(_, a, _) => out.push(a),
                Entry::Sub(_, l) => leaves(l, out),
                Entry::Sep => {}
            }
        }
    }
    let mut all = Vec::new();
    leaves(entries(true, false, true), &mut all);
    rig.cx.run_until_parked();
    for action in all {
        let name = action.name();
        // Git items are handled only inside a repository; this rig is not one.
        if name.starts_with("menu::Git") {
            continue;
        }
        let ok = rig.cx.update(|window, cx| window.is_action_available(action.as_ref(), cx));
        assert!(ok, "{name} has no handler in the editor");
    }
}

#[gpui_kit::test]
fn a_late_selection_answer_does_not_select_in_newer_text(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"let abc = 1;\n")]);
    open(&mut rig, "a.fk");
    let v = view(&rig);
    rig.until("synced", |cx| v.read_with(cx, |v, cx| v.text(cx).len() == 13));
    select(&mut rig, 5..6);
    // Dispatch both keys before pumping the executor so the selection reply is always late.
    rig.cx.simulate_keystrokes("alt-up x");
    for _ in 0..20 {
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(text(&rig), "let axc = 1;\n");
    assert_eq!(selected(&rig), 6..6);
}

#[gpui_kit::test]
fn cmd_home_and_cmd_end_go_to_the_file_ends_and_shift_selects(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "one\ntwo\nthree\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 5..5);
    press(&mut rig, "cmd-home");
    assert_eq!(selected(&rig), 0..0);
    press(&mut rig, "cmd-end");
    assert_eq!(selected(&rig), 14..14);
    press(&mut rig, "cmd-shift-home");
    assert_eq!(selected(&rig), 0..14);
}

#[gpui_kit::test]
fn shift_down_twice_does_not_open_search_everywhere(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\nef\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 0..0);
    let shift = Modifiers { shift: true, ..Default::default() };
    for _ in 0..2 {
        rig.cx.simulate_modifiers_change(shift);
        press(&mut rig, "shift-down");
        rig.cx.simulate_modifiers_change(Modifiers::none());
    }
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.everywhere().read(cx).is_open()));
}

#[gpui_kit::test]
fn undo_back_to_the_saved_text_clears_the_modified_mark(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.go", "package a\n\nfunc f() {\n\tx :=\n\t\t1\n}\n")]));
    open(&mut rig, "a.go");
    let v = view(&rig);
    let dirty = |cx: &gpui_kit::VisualTestContext| v.read_with(cx, |v, _| v.is_dirty());
    select(&mut rig, 24..24);
    press(&mut rig, "ctrl-shift-j");
    rig.until("the join", |r| dirty(r));
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "package a\n\nfunc f() {\n\tx :=\n\t\t1\n}\n");
    rig.until("clean after undo", |r| !dirty(r));
    select(&mut rig, 0..0);
    press(&mut rig, "x");
    rig.until("the typing", |r| dirty(r));
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "package a\n\nfunc f() {\n\tx :=\n\t\t1\n}\n");
    rig.until("clean after undo of typing", |r| !dirty(r));
}

#[gpui_kit::test]
fn several_edits_undone_to_the_saved_text_clear_the_modified_mark(cx: &mut TestAppContext) {
    let src = "package a\n\nfunc f() {\n\tt.Run(\n\t\t1)\n}\n";
    let mut rig = rig_with(cx, &files(&[("a.go", src)]));
    open(&mut rig, "a.go");
    let v = view(&rig);
    let dirty = |cx: &TestAppContext| v.read_with(cx, |v, _| v.is_dirty());
    select(&mut rig, 24..24);
    press(&mut rig, "ctrl-shift-j");
    select(&mut rig, 12..12);
    press(&mut rig, "ctrl-shift-u");
    press(&mut rig, "cmd-shift-enter");
    rig.until("the edits", |r| dirty(r));
    for _ in 0..3 {
        press(&mut rig, common::UNDO);
    }
    assert_eq!(text(&rig), src);
    rig.until("clean after undo", |r| !dirty(r));
}

#[gpui_kit::test]
fn a_breakpoint_and_an_earlier_save_do_not_keep_the_mark_after_undo(cx: &mut TestAppContext) {
    let src = "package a\n\nfunc f() {\n\tt.Run(\n\t\t1)\n}\n";
    let mut rig = rig_with(cx, &files(&[("a.go", src)]));
    open(&mut rig, "a.go");
    let v = view(&rig);
    let dirty = |cx: &TestAppContext| v.read_with(cx, |v, _| v.is_dirty());
    let file = rig.project().join("a.go");
    let breakpoints = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| breakpoints.update(cx, |b, cx| b.toggle(&file, 3, cx)));
    select(&mut rig, 0..0);
    press(&mut rig, "x cmd-s");
    let on_disk = file.clone();
    rig.until("the save", move |_| std::fs::read_to_string(&on_disk).is_ok_and(|t| t.starts_with("xpackage")));
    rig.until("clean after save", |r| !dirty(r));
    let saved = text(&rig);
    select(&mut rig, 24..24);
    press(&mut rig, "ctrl-shift-j");
    rig.until("the join", |r| dirty(r));
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), saved);
    rig.until("clean after undo", |r| !dirty(r));
}

#[gpui_kit::test]
fn shift_pressed_twice_alone_opens_search_everywhere_on_the_all_tab(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\n")]));
    open(&mut rig, "a.rs");
    let shift = Modifiers { shift: true, ..Default::default() };
    for _ in 0..2 {
        rig.cx.simulate_modifiers_change(shift);
        rig.cx.simulate_modifiers_change(Modifiers::none());
    }
    rig.cx.run_until_parked();
    let everywhere = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    assert!(everywhere.read_with(&rig.cx, |e, _| e.is_open()));
    assert_eq!(everywhere.read_with(&rig.cx, |e, _| e.tab()), ide_gpui::everywhere::Tab::All);
}

#[gpui_kit::test]
fn double_alt_then_down_adds_a_caret_below(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let mut rig = rig_with(cx, &files(&[("a.rs", "abcd\nabcd\nabcd\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 1..1);
    let alt = Modifiers { alt: true, ..Default::default() };
    rig.cx.simulate_modifiers_change(alt);
    rig.cx.simulate_modifiers_change(Modifiers::none());
    rig.cx.simulate_modifiers_change(alt);
    press(&mut rig, "alt-down");
    rig.cx.simulate_modifiers_change(Modifiers::none());
    assert_eq!(carets(&rig).len(), 2);
    assert!(carets(&rig).contains(&(6..6)));
}

#[gpui_kit::test]
fn cmd_shift_8_turns_column_mode_on_and_off(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.rs", "ab\ncd\n")]));
    open(&mut rig, "a.rs");
    let column = |rig: &Rig| view(rig).read_with(&rig.cx, |v, cx| v.state.read(cx).is_column_mode());
    assert!(!column(&rig));
    press(&mut rig, "cmd-shift-8");
    assert!(column(&rig));
    press(&mut rig, "cmd-shift-8");
    assert!(!column(&rig));
}

#[gpui_kit::test]
fn alt_drag_selects_the_same_columns_on_every_row(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point};
    let mut rig = rig_with(cx, &files(&[("a.rs", "abcdefghijkl\nabcdefghijkl\nabcdefghijkl\n")]));
    open(&mut rig, "a.rs");
    select(&mut rig, 0..0);
    rig.cx.run_until_parked();
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    // From the middle of row 0's third character to the middle of row 2's seventh.
    let (a, b) = state.read_with(&rig.cx, |s, _| (s.range_to_bounds(&(2..3)), s.range_to_bounds(&(32..33))));
    let (from, to) = (a.expect("laid out").center(), b.expect("laid out").center());
    let alt = Modifiers { alt: true, ..Default::default() };
    rig.cx.simulate_mouse_down(from, MouseButton::Left, alt);
    for step in 1..=4 {
        let f = step as f32 / 4.;
        let at = point(from.x + (to.x - from.x) * f, from.y + (to.y - from.y) * f);
        rig.cx.simulate_mouse_move(at, MouseButton::Left, alt);
    }
    rig.cx.simulate_mouse_up(to, MouseButton::Left, alt);
    rig.cx.run_until_parked();
    let mut list = carets(&rig);
    list.sort_by_key(|r| r.start);
    assert_eq!(list.len(), 3, "{list:?}");
    let width = list[0].len();
    assert!(width > 0, "{list:?}");
    for (row, range) in list.iter().enumerate() {
        assert_eq!(range.len(), width, "{list:?}");
        assert_eq!(range.start - row * 13, list[0].start, "{list:?}");
    }
}

#[gpui_kit::test]
fn java_conversion_keeps_its_warning_and_destination_when_the_watcher_wins(cx: &mut TestAppContext) {
    use std::time::{Duration, Instant};

    let source = "class Limits {\n    void reset(int a, int b) {\n        a = b = 0;\n    }\n}\n";
    let mut rig = rig_with(cx, &files(&[("Limits.java", source)]));
    rig.trust();
    open(&mut rig, "Limits.java");
    let java = rig.project().join("Limits.java");
    let kotlin = java.with_extension("kt");
    let ws = rig.ws.clone();
    let events = ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::lsp::ConvertJavaToKotlin), cx));

    // The host runs on its own runtime. Do not pump GPUI futures until after the removal event
    // has been delivered. Holding a DocView here would mask the dropped weak callback.
    let deadline = Instant::now() + Duration::from_secs(30);
    while java.exists() || !kotlin.is_file() {
        assert!(Instant::now() < deadline, "the host did not convert Limits.java");
        std::thread::sleep(Duration::from_millis(5));
    }
    let event = ide_core::IdeEvent::FsChanged {
        created: vec![kotlin.clone().into()],
        modified: vec![],
        removed: vec![java.clone().into()],
        ignore_rules: vec![],
    };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(event))));
    assert_eq!(view(&rig).read_with(&rig.cx, |v, _| v.path.clone()), java);
    rig.until("the converted tab", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == kotlin))
    });
    assert!(text(&rig).contains("// a = b = 0;"));
    // The tab can follow the file before the host's answer arrives.
    rig.until("the warning", |cx| {
        ws.read_with(cx, |w, cx| {
            let said = |e: &str| e.contains("could not be converted") && e.contains("chained assignment");
            w.overlay().read(cx).log().iter().any(|e| said(&e.text))
        })
    });
}
