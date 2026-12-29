//! The Data view of a CSV file: only the cells in view are built, and the grid keeps undo, redo and save.

mod common;

use common::{Rig, UNDO, rig_with};
use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ScrollDelta, ScrollEvent, TestAppContext};
use gpui_kit::{point, px};

fn open_data(rig: &mut Rig, name: &str) {
    open(rig, name);
    click(rig, "delimited-Data", 1);
}

fn open(rig: &mut Rig, name: &str) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
}

fn close(rig: &mut Rig) {
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_active(window, cx)));
    let ws = rig.ws.clone();
    rig.until("no tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().is_empty()));
}

/// Double-clicks the cell and applies `value` in the Edit cell prompt.
fn edit_cell(rig: &mut Rig, row: usize, col: usize, value: &str) {
    let cell: &'static str = format!("data-cell-{row}-{col}").leak();
    click(rig, cell, 2);
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    rig.cx.simulate_input(value);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Apply", window, cx)));
    rig.cx.run_until_parked();
}

/// Drags the header of column `from` onto the header of column `to`.
fn drag_column(rig: &mut Rig, from: usize, to: usize) {
    let (from, to): (&'static str, &'static str) =
        (format!("data-column-{from}").leak(), format!("data-column-{to}").leak());
    assert!(shown(rig, from) && shown(rig, to));
    let (start, end) = (rig.cx.debug_bounds(from).unwrap().center(), rig.cx.debug_bounds(to).unwrap().center());
    let left = MouseButton::Left;
    rig.cx.simulate_mouse_down(start, left, Modifiers::none());
    for step in 1..=4 {
        let t = step as f32 / 4.;
        let at = point(start.x + (end.x - start.x) * t, start.y + (end.y - start.y) * t);
        rig.cx.simulate_mouse_move(at, left, Modifiers::none());
    }
    rig.cx.simulate_mouse_up(end, left, Modifiers::none());
    rig.cx.run_until_parked();
}

/// Saves the active file and returns its bytes once they differ from `before`.
fn save(rig: &mut Rig, name: &str, before: &[u8]) -> String {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    let file = rig.project().join(name);
    rig.until("the save", |cx| {
        std::fs::read(&file).is_ok_and(|b| b != before) && !view.read_with(cx, |v, _| v.is_dirty())
    });
    std::fs::read_to_string(&file).unwrap()
}

fn shown(rig: &mut Rig, selector: &'static str) -> bool {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).is_some()
}

fn click(rig: &mut Rig, selector: &'static str, count: usize) {
    assert!(shown(rig, selector), "{selector} is on screen");
    let at = rig.cx.debug_bounds(selector).unwrap().center();
    for click_count in 1..=count {
        let button = MouseButton::Left;
        let modifiers = Modifiers::none();
        rig.cx.simulate_event(MouseDownEvent { position: at, button, modifiers, click_count, first_mouse: false });
        rig.cx.simulate_event(MouseUpEvent { position: at, button, modifiers, click_count });
    }
    rig.cx.run_until_parked();
}

fn text(rig: &Rig) -> String {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn the_data_view_builds_only_the_cells_in_view(cx: &mut TestAppContext) {
    let header: Vec<String> = (0..200).map(|c| format!("h{c}")).collect();
    let mut csv = header.join(",") + "\n";
    for r in 0..300 {
        csv += &(0..200).map(|c| format!("{r}.{c}")).collect::<Vec<_>>().join(",");
        csv += "\n";
    }
    let mut rig = rig_with(cx, &[("wide.csv", csv.as_bytes())]);
    open_data(&mut rig, "wide.csv");
    assert!(shown(&mut rig, "data-cell-0-0"));
    assert!(!shown(&mut rig, "data-cell-0-199"), "a column far to the right is not built");
    assert!(!shown(&mut rig, "data-cell-99-0"), "a row far below is not built");

    let at = rig.cx.debug_bounds("delimited-data").expect("the grid").center();
    for delta in [point(px(-40_000.), px(0.)), point(px(0.), px(-40_000.))] {
        rig.cx.simulate_event(ScrollEvent { position: at, delta: ScrollDelta::Pixels(delta), ..Default::default() });
    }
    assert!(shown(&mut rig, "data-cell-99-199"), "the last cell of the page after scrolling to it");
    assert!(!shown(&mut rig, "data-cell-0-0"));
}

#[gpui_kit::test]
fn the_grid_has_the_keyboard_for_undo_redo_and_save(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.csv", b"id,code\n1,\"007\"\n")]);
    open_data(&mut rig, "a.csv");
    let in_grid =
        |rig: &mut Rig| rig.cx.update(|window, _| window.context_stack().iter().any(|c| c.contains("DelimitedGrid")));
    assert!(in_grid(&mut rig), "the Data view takes the focus");

    click(&mut rig, "data-cell-1-1", 2);
    let (select_all, undo, redo) =
        if cfg!(target_os = "macos") { ("cmd-a", "cmd-z", "cmd-shift-z") } else { ("ctrl-a", "ctrl-z", "ctrl-y") };
    rig.cx.simulate_keystrokes(select_all);
    rig.cx.simulate_input("008");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Apply", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "id,code\n1,\"008\"\n");
    assert!(in_grid(&mut rig), "the grid has the keyboard again after the edit");

    rig.cx.simulate_keystrokes(undo);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "id,code\n1,\"007\"\n");
    rig.cx.simulate_keystrokes(redo);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "id,code\n1,\"008\"\n");

    rig.cx.simulate_keystrokes("cmd-s");
    let file = rig.project().join("a.csv");
    rig.until("the save", |_| std::fs::read_to_string(&file).is_ok_and(|t| t.contains("008")));
}

/// Excel's CSV: CRLF between records, a bare LF inside a quoted cell.
const EXCEL: &[u8] = b"id,note\r\n1,\"first\nsecond\"\r\n2,plain\r\n";

#[gpui_kit::test]
fn a_cell_edited_in_the_data_view_leaves_the_other_line_breaks_alone(cx: &mut TestAppContext) {
    let tsv: &[u8] = b"id\tnote\r\n1\t\"first\nsecond\"\r\n2\tplain\r\n";
    let mostly_lf: &[u8] = b"id,note\n1,\"a\r\nb\"\n2,plain\n";
    // Quoted separators, escaped quotes and empty fields keep their spelling as well.
    let excel: &[u8] = b"id,note,extra\r\n1,\"first\nsecond\",\r\n2,plain,\"a \"\"q\"\", b\"\r\n";
    let mut rig = rig_with(cx, &[("excel.csv", excel), ("excel.tsv", tsv), ("mostly-lf.csv", mostly_lf)]);
    for (name, bytes, expected) in [
        ("excel.csv", excel, "id,note,extra\r\n1,\"first\nsecond\",\r\n2,edited,\"a \"\"q\"\", b\"\r\n"),
        ("excel.tsv", tsv, "id\tnote\r\n1\t\"first\nsecond\"\r\n2\tedited\r\n"),
        ("mostly-lf.csv", mostly_lf, "id,note\n1,\"a\r\nb\"\n2,edited\n"),
    ] {
        open_data(&mut rig, name);
        edit_cell(&mut rig, 2, 1, "edited");
        assert_eq!(save(&mut rig, name, bytes), expected, "{name}");
        close(&mut rig);
    }
}

#[gpui_kit::test]
fn a_cell_edit_and_a_column_move_undo_in_the_text_view(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.csv", EXCEL)]);
    open_data(&mut rig, "a.csv");
    edit_cell(&mut rig, 2, 1, "edited");
    let edited = "id,note\n1,\"first\nsecond\"\n2,edited\n";
    assert_eq!(text(&rig), edited);
    drag_column(&mut rig, 1, 0);
    assert_eq!(text(&rig), "note,id\n\"first\nsecond\",1\nedited,2\n");

    click(&mut rig, "delimited-Text", 1);
    assert!(!shown(&mut rig, "delimited-data"));
    rig.cx.simulate_keystrokes(UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), edited, "the Text view undoes the column move");
    click(&mut rig, "delimited-Data", 1);
    assert!(shown(&mut rig, "data-cell-2-1"), "the Data view shows the same text as a grid");
    assert_eq!(text(&rig), edited);
    assert_eq!(save(&mut rig, "a.csv", EXCEL), "id,note\r\n1,\"first\nsecond\"\r\n2,edited\r\n");
}

#[gpui_kit::test]
fn a_saved_csv_opens_again_in_the_view_it_was_left_in(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.csv", EXCEL), ("b.csv", b"x\n1\n")]);
    open_data(&mut rig, "a.csv");
    edit_cell(&mut rig, 2, 1, "saved");
    save(&mut rig, "a.csv", EXCEL);
    close(&mut rig);
    open(&mut rig, "a.csv");
    assert!(shown(&mut rig, "data-cell-2-1"), "the Data view, as the file was left");

    click(&mut rig, "delimited-Text", 1);
    close(&mut rig);
    open(&mut rig, "a.csv");
    assert!(!shown(&mut rig, "delimited-data"), "the Text view, as the file was left");
    close(&mut rig);
    open(&mut rig, "b.csv");
    assert!(!shown(&mut rig, "delimited-data"), "another file opens in the Text view");
}

#[gpui_kit::test]
fn a_csv_the_grid_cannot_read_stays_editable_as_text_with_its_bytes(cx: &mut TestAppContext) {
    let bad: &[u8] = b"id,note\r\n1,\"unclosed\n2,x\r\n";
    let mut rig = rig_with(cx, &[("bad.csv", bad)]);
    open_data(&mut rig, "bad.csv");
    assert!(!shown(&mut rig, "delimited-data"), "no grid for an unclosed quote");
    click(&mut rig, "delimited-Text", 1);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.replace_text(0..0, "# ".into(), window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(save(&mut rig, "bad.csv", bad), "# id,note\r\n1,\"unclosed\n2,x\r\n");
}

#[gpui_kit::test]
fn first_record_as_header_is_a_view_preference(cx: &mut TestAppContext) {
    let source = b"id,team,value\r\n1,\"East, West\",\r\n2,West,14\r\n";
    let mut rig = rig_with(cx, &[("table.csv", source)]);
    open_data(&mut rig, "table.csv");
    assert!(shown(&mut rig, "data-cell-2-2"));
    let before = text(&rig);
    click(&mut rig, "delimited-header", 1);
    assert!(!shown(&mut rig, "data-cell-2-2"));
    assert_eq!(text(&rig), before);
    edit_cell(&mut rig, 0, 1, "new");
    assert!(text(&rig).contains("1,\"new\","));
    assert!(text(&rig).starts_with("id,team,value"));
    rig.cx.simulate_keystrokes(UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), before);
    assert_eq!(std::fs::read(rig.project().join("table.csv")).unwrap(), source);
    click(&mut rig, "delimited-header", 1);
    assert!(shown(&mut rig, "data-cell-2-2"));
}
