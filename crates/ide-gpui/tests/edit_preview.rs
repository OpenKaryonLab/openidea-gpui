//! The edit preview dialog: Space toggles a row, a blocked row stays unchecked, Enter hands the checked indexes to the
//! caller, an error stays in the dialog and Escape applies nothing.

mod common;

use common::{Rig, rig};
use gpui_kit::{Task, TestAppContext};
use ide_gpui::editpreview::{self, Handlers, Row, Spec};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

fn row(label: &str, checked: bool, blocked: Option<&str>) -> Row {
    Row {
        label: label.to_owned(),
        after: format!("after {label}"),
        checked,
        blocked: blocked.map(str::to_owned),
        ..Row::default()
    }
}

fn open(rig: &mut Rig, calls: &Rc<RefCell<Vec<Vec<usize>>>>, fail_first: bool) {
    let rows = vec![row("a", false, None), row("b", true, Some("covered by nativeMain")), row("c", true, None)];
    let spec = Spec { title: "Preview".into(), note: None, action: "Apply".into(), extra: None, rows };
    let (calls, tries) = (calls.clone(), Rc::new(Cell::new(0)));
    let handlers = Handlers {
        toggled: None,
        apply: Box::new(move |indexes, _, _| {
            calls.borrow_mut().push(indexes);
            tries.set(tries.get() + 1);
            Task::ready(if fail_first && tries.get() == 1 { Err("boom".to_owned()) } else { Ok(()) })
        }),
        extra: None,
    };
    rig.cx.update(|window, cx| editpreview::open(spec, handlers, window, cx));
    rig.until("the dialog", |cx| cx.debug_bounds("edit-preview").is_some());
}

#[gpui_kit::test]
fn space_toggles_a_blocked_row_stays_and_apply_gets_the_checked_rows(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let calls = Rc::new(RefCell::new(Vec::new()));
    open(&mut rig, &calls, true);
    assert!(rig.cx.debug_bounds("edit-preview-check-1").is_some());

    rig.cx.simulate_keystrokes("space down space");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    // Row b is blocked: its checked flag from the caller never counts.
    assert_eq!(*calls.borrow(), vec![vec![0, 2]]);
    assert!(rig.cx.debug_bounds("edit-preview").is_some(), "an Err keeps the dialog open");
    assert!(rig.cx.debug_bounds("edit-preview-error").is_some());

    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(calls.borrow().len(), 2);
    assert!(rig.cx.debug_bounds("edit-preview").is_none(), "Ok closes the dialog");
}

#[gpui_kit::test]
fn escape_applies_nothing(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let calls = Rc::new(RefCell::new(Vec::new()));
    open(&mut rig, &calls, false);
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("edit-preview").is_none());
    assert!(calls.borrow().is_empty());
}

#[gpui_kit::test]
fn enter_on_the_focused_cancel_button_applies_nothing(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let calls = Rc::new(RefCell::new(Vec::new()));
    open(&mut rig, &calls, false);
    rig.cx.simulate_keystrokes("tab enter");
    rig.cx.run_until_parked();
    assert!(calls.borrow().is_empty(), "Enter on Cancel must not apply");
}

#[gpui_kit::test]
fn a_click_on_a_row_selects_it_without_toggling(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let calls = Rc::new(RefCell::new(Vec::new()));
    open(&mut rig, &calls, false);
    let at = rig.cx.debug_bounds("edit-preview-row-0").unwrap().center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(*calls.borrow(), vec![vec![2]]);
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_buttons_apply_and_cancel_by_their_selectors(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let calls = Rc::new(RefCell::new(Vec::new()));
    open(&mut rig, &calls, false);
    click(&mut rig, "edit-preview-apply");
    assert_eq!(*calls.borrow(), vec![vec![2]]);
    assert!(rig.cx.debug_bounds("edit-preview").is_none());
    open(&mut rig, &calls, false);
    click(&mut rig, "edit-preview-cancel");
    assert_eq!(calls.borrow().len(), 1);
    assert!(rig.cx.debug_bounds("edit-preview").is_none());
}
