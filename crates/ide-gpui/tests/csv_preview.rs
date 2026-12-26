//! A CSV file over the editor's size limit opens as a read-only table that is read page by page.

mod common;

use common::rig_with;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::csvpreview::{CsvPreview, PAGE, tab_key};

fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
}

fn numbers(rig: &common::Rig, view: &Entity<CsvPreview>) -> (String, usize) {
    view.read_with(&rig.cx, |v, cx| {
        let rows = &v.grid().read(cx).rows;
        (rows[0][0].clone().unwrap(), rows.len())
    })
}

#[gpui_kit::test]
fn a_csv_too_large_to_edit_opens_as_pages_of_a_table(cx: &mut TestAppContext) {
    let text: String = (1..=1200).map(|i| format!("{i},\"a, b\"\n")).collect();
    let mut rig = rig_with(cx, &[("big.csv", text.as_bytes())]);
    let path = rig.project().join("big.csv");
    // A sparse tail makes the file too large without writing it.
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(ide_vfs::MAX_OPEN_SIZE + 1).unwrap();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    let key = tab_key(&path);
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).extra(&key).is_some()));
    let view: Entity<CsvPreview> =
        ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key)).unwrap().downcast().unwrap();
    let v = view.clone();
    rig.until("the first page", |cx| v.read_with(cx, |v, _| !v.loading));
    assert_eq!(view.read_with(&rig.cx, |v, _| v.error.clone()), None);
    assert_eq!(numbers(&rig, &view), ("1".into(), PAGE));
    let cell = view.read_with(&rig.cx, |v, cx| v.grid().read(cx).rows[0][1].clone());
    assert_eq!(cell.as_deref(), Some("a, b"));
    click(&mut rig, "csv-next");
    let v = view.clone();
    rig.until("the second page", |cx| v.read_with(cx, |v, _| !v.loading));
    assert_eq!(numbers(&rig, &view), ("501".into(), PAGE));
    click(&mut rig, "csv-previous");
    assert_eq!(numbers(&rig, &view), ("1".into(), PAGE));
}
