//! Fill Missing Arguments: a fill from the host is one snippet edit whose tab stops walk the values, undone in one step;
//! several fills are listed to pick from.

mod common;

use common::{Rig, rig_fake, rig_with};
use gpui_kit::TestAppContext;
use gpui_kit::component::input::Position;
use ide_core::{Pos, Range};
use ide_lsp::types::KotlinFill;

const CALL: &str = "call(1)\n";

fn fill(label: &str, snippet: &str) -> KotlinFill {
    KotlinFill {
        label: label.into(),
        range: Range { start: Pos::new(0, 6), end: Pos::new(0, 6) },
        snippet: snippet.into(),
    }
}

fn open(
    rig: &mut Rig,
    name: &str,
) -> (gpui_kit::Entity<ide_gpui::editor::DocView>, gpui_kit::Entity<gpui_kit::component::input::EditorState>) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    (view, state)
}

fn text(
    rig: &Rig,
    state: &gpui_kit::Entity<gpui_kit::component::input::EditorState>,
) -> (String, std::ops::Range<usize>) {
    state.read_with(&rig.cx, |s, _| (s.text().to_string(), s.selected_range()))
}

#[gpui_kit::test]
fn one_fill_applies_at_once_and_tab_walks_its_stops(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", CALL.as_bytes())]);
    let (view, state) = open(&mut rig, "a.fk");
    let one = fill("call(a: Int, b: Int, c: Int)", ", b = ${1:TODO()}, c = ${2:TODO()}");
    view.update_in(&mut rig.cx, |v, window, cx| v.apply_fills(vec![one], window, cx));
    rig.cx.run_until_parked();
    let (after, selected) = text(&rig, &state);
    assert_eq!(after, "call(1, b = TODO(), c = TODO())\n");
    assert_eq!(&after[selected.clone()], "TODO()");
    rig.cx.simulate_keystrokes("tab");
    let (after, second) = text(&rig, &state);
    assert_eq!(&after[second.clone()], "TODO()");
    assert!(second.start > selected.start);

    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, CALL, "one undo restores the call");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn several_fills_are_listed_and_the_picked_one_applies(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", CALL.as_bytes())]);
    let (view, state) = open(&mut rig, "a.fk");
    let fills =
        vec![fill("call(a: Int, b: Int)", ", b = ${1:TODO()}"), fill("call(a: Int, c: Int)", ", c = ${1:TODO()}")];
    view.update_in(&mut rig.cx, |v, window, cx| v.apply_fills(fills, window, cx));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, CALL, "nothing applies before the pick");
    rig.cx.simulate_keystrokes("down down enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "call(1, c = TODO())\n");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_pick_after_an_edit_changes_nothing(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", CALL.as_bytes())]);
    let (view, state) = open(&mut rig, "a.fk");
    let fills =
        vec![fill("call(a: Int, b: Int)", ", b = ${1:TODO()}"), fill("call(a: Int, c: Int)", ", c = ${1:TODO()}")];
    view.update_in(&mut rig.cx, |v, window, cx| v.apply_fills(fills, window, cx));
    rig.cx.run_until_parked();
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(1, 0), window, cx));
    rig.cx.simulate_input("x");
    rig.cx.run_until_parked();
    let edited = text(&rig, &state).0;
    rig.cx.simulate_keystrokes("down down enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, edited, "the list was made for another version of the file");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

fn refusal(e: &ide_gpui::prompt::Entry) -> bool {
    e.text.starts_with("Cannot perform refactoring")
}

fn refusals(rig: &Rig) -> usize {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().filter(|e| refusal(e)).count())
}

fn right_click_in_the_text(rig: &mut Rig, view: &gpui_kit::Entity<ide_gpui::editor::DocView>) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (row, code) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::FoldIcons).unwrap();
        (s.row_bounds(1).expect("laid out"), x + width)
    });
    let at = gpui_kit::point(code + gpui_kit::px(40.), row.center().y);
    rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

fn caret_in_the_call(rig: &mut Rig, name: &str) {
    let (_, state) = open(rig, name);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(1, 16), window, cx);
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_action_runs_in_a_kotlin_file_and_leaves_the_text_alone_without_a_server(cx: &mut TestAppContext) {
    let src = "fun order(a: Int) {}\nfun f() = order()\n";
    let mut rig = rig_with(cx, &[("a.kt", src.as_bytes())]);
    caret_in_the_call(&mut rig, "a.kt");
    rig.cx.dispatch_action(ide_gpui::kotlinfill::FillMissingArguments);
    let ws = rig.ws.clone();
    rig.until("the refusal", |cx| ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(refusal)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), src);
}

#[gpui_kit::test]
fn the_action_does_nothing_in_other_files(cx: &mut TestAppContext) {
    let src = "fun order(a: Int) {}\nfun f() = order()\n";
    let mut rig = rig_with(cx, &[("a.txt", src.as_bytes())]);
    caret_in_the_call(&mut rig, "a.txt");
    rig.cx.dispatch_action(ide_gpui::kotlinfill::FillAllArguments);
    rig.cx.run_until_parked();
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    assert_eq!(refusals(&rig), 0);
}

#[gpui_kit::test]
fn the_context_menu_has_the_fills_in_a_kotlin_file_only(cx: &mut TestAppContext) {
    let src = "fun order(a: Int) {}\nfun f() = order()\n";
    let mut rig = rig_with(cx, &[("a.kt", src.as_bytes())]);
    let (view, _) = open(&mut rig, "a.kt");
    right_click_in_the_text(&mut rig, &view);
    rig.cx.simulate_keystrokes("f i l l enter");
    let ws = rig.ws.clone();
    rig.until("the refusal", |cx| ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(refusal)));
}

#[gpui_kit::test]
fn the_context_menu_of_another_file_has_no_fills(cx: &mut TestAppContext) {
    let src = "fun order(a: Int) {}\nfun f() = order()\n";
    let mut rig = rig_with(cx, &[("a.txt", src.as_bytes())]);
    let (view, _) = open(&mut rig, "a.txt");
    right_click_in_the_text(&mut rig, &view);
    rig.cx.simulate_keystrokes("f i l l enter");
    rig.cx.run_until_parked();
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    assert_eq!(refusals(&rig), 0);
}

#[gpui_kit::test]
fn a_fill_after_wide_characters_lands_at_its_utf16_column(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", "é😀call(1)\n".as_bytes())]);
    let (view, state) = open(&mut rig, "a.fk");
    let at = Pos::new(0, 9);
    let wide = KotlinFill {
        label: "call(a: Int, b: Int)".into(),
        range: Range { start: at, end: at },
        snippet: ", b = ${1:TODO()}".into(),
    };
    view.update_in(&mut rig.cx, |v, window, cx| v.apply_fills(vec![wide], window, cx));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "é😀call(1, b = TODO())\n");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_comment_with_dollars_survives_the_fill_as_written(cx: &mut TestAppContext) {
    let comment = "// from $HOME ${BASE} $1";
    let before = format!("g(\n    a = 1 {comment}\n)\n");
    let (mut rig, _) = rig_fake(cx, &[("a.fk", before.as_bytes())]);
    let (view, state) = open(&mut rig, "a.fk");
    let (from, to) = (Pos::new(1, 9), Pos::new(1, 10 + comment.len() as u32));
    let escaped = "// from \\$HOME \\${BASE\\} \\$1";
    let snippet = format!(", {escaped}\n    b = ${{1:TODO()}}");
    let one = KotlinFill { label: "g(a: Int, b: Int)".into(), range: Range { start: from, end: to }, snippet };
    view.update_in(&mut rig.cx, |v, window, cx| v.apply_fills(vec![one], window, cx));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, format!("g(\n    a = 1, {comment}\n    b = TODO()\n)\n"));
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
}
