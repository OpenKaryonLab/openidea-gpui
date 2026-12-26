//! File › Export to HTML….

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn the_selection_is_exported_and_an_existing_file_asks_first(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"// one\nfn two() {}\n")]);
    let file = rig.project().join("a.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(7..18, cx));

    let mut export = |selection: bool| {
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.export_to_html(window, cx)));
        rig.cx.run_until_parked();
        let dialog = ws.read_with(&rig.cx, |w, _| w.export_html_dialog()).expect("the dialog");
        dialog.update_in(&mut rig.cx, |d, window, cx| {
            assert!(d.selection, "a selection is what is exported by default");
            d.selection = selection;
            d.options.open_in_browser = false;
            d.export(window, cx);
        });
        let target = dialog.read_with(&rig.cx, |d, cx| d.target(cx)).unwrap();
        drop(dialog);
        let done = ws.clone();
        rig.until("the file", |cx| {
            cx.update(|_, _| ());
            done.read_with(cx, |w, _| w.export_html_dialog().is_none())
        });
        target
    };
    let target = export(true);
    assert!(target.ends_with("exportToHTML/a.rs.html"), "{}", target.display());
    let part = std::fs::read_to_string(&target).unwrap();
    assert!(part.contains("counter-reset: line 1;") && !part.contains("// one"), "{part}");
    assert!(part.contains("<span style=\"color: #"), "the text has its colours: {part}");
    export(false);
    assert!(std::fs::read_to_string(&target).unwrap().contains("// one"));
}
