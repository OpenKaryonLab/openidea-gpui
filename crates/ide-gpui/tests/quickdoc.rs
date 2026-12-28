//! F1 opens the quick documentation window; a second press pins it and it stays while the caret moves.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::TestAppContext;

fn open(cx: &mut TestAppContext) -> (Rig, gpui_kit::Entity<ide_gpui::editor::DocView>) {
    open_source(cx, b"let value = 1;\nfn helper() {}\n", 5)
}

fn open_source(
    cx: &mut TestAppContext,
    source: &[u8],
    caret: usize,
) -> (Rig, gpui_kit::Entity<ide_gpui::editor::DocView>) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", source)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    rig.until("the text", |cx| s.read_with(cx, |s, _| s.text().len() > 5));
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    (rig, view)
}

fn shown(rig: &mut Rig, view: &gpui_kit::Entity<ide_gpui::editor::DocView>) {
    let v = view.clone();
    rig.until_clocked("the window", |cx| v.read_with(cx, |v, _| v.quick_doc().is_some()));
}

#[gpui_kit::test]
fn an_unpinned_window_closes_when_the_caret_moves(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    rig.cx.simulate_keystrokes("f1");
    shown(&mut rig, &view);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.quick_doc()), Some((false, "hover text".to_owned())));
    rig.cx.simulate_keystrokes("right");
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.quick_doc().is_none()));
}

#[gpui_kit::test]
fn a_pinned_window_stays_while_the_caret_moves_and_the_text_changes(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    rig.cx.simulate_keystrokes("f1");
    shown(&mut rig, &view);
    rig.cx.simulate_keystrokes("f1");
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.quick_doc().is_some_and(|(pinned, _)| pinned)));
    rig.cx.simulate_keystrokes("right right");
    rig.cx.simulate_input("x");
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.quick_doc().is_some_and(|(pinned, _)| pinned)));
}

#[gpui_kit::test]
fn a_pinned_window_follows_the_caret_and_colours_its_code(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    rig.cx.simulate_keystrokes("f1");
    shown(&mut rig, &view);
    rig.cx.simulate_keystrokes("f1");
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, _| v.quick_doc_coloured()), 0);
    rig.cx.simulate_keystrokes("down");
    let v = view.clone();
    rig.until_clocked("the window of the new caret", |cx| {
        v.read_with(cx, |v, _| v.quick_doc().is_some_and(|(_, t)| t.contains("fn helper()")))
    });
    let (pinned, text) = view.read_with(&rig.cx, |v, _| v.quick_doc()).unwrap();
    assert!(pinned && text.contains("docs of helper"), "{text:?}");
    assert!(view.read_with(&rig.cx, |v, _| v.quick_doc_coloured()) > 0, "the signature has syntax colours");
}

#[gpui_kit::test]
fn a_long_kotlin_constructor_is_wrapped_in_the_popup_and_the_pinned_window(cx: &mut TestAppContext) {
    let declaration = "data class DeliveryOptions(val region: String, val service: String = \"standard\", val postalCode: String, val recipient: String, val phoneNumber: String? = null, val instructions: String? = null, val trackingId: String? = null, val tags: Map<String, String> = emptyMap())";
    let wrapped = "data class DeliveryOptions(\n    val region: String,\n    val service: String = \"standard\",\n    val postalCode: String,\n    val recipient: String,\n    val phoneNumber: String? = null,\n    val instructions: String? = null,\n    val trackingId: String? = null,\n    val tags: Map<String, String> = emptyMap()\n)";
    let example = declaration;
    let (mut rig, view) = open_source(cx, format!("{declaration}\n").as_bytes(), 5);
    rig.cx.simulate_keystrokes("f1");
    shown(&mut rig, &view);
    let expected = format!("{wrapped}\n{example}");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.quick_doc()), Some((false, expected.clone())));
    rig.cx.simulate_keystrokes("f1");
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, _| v.quick_doc()), Some((true, expected)));
    assert!(view.read_with(&rig.cx, |v, _| v.quick_doc_coloured()) > 0);
}

#[gpui_kit::test]
fn the_signature_below_a_diagnostic_is_wrapped_too(cx: &mut TestAppContext) {
    let declaration = "data class UnresolvedOpts(val region: String, val service: String = \"standard\", val postalCode: String, val x: Int)";
    let wrapped = "data class UnresolvedOpts(\n    val region: String,\n    val service: String = \"standard\",\n    val postalCode: String,\n    val x: Int\n)";
    let (mut rig, view) = open_source(cx, format!("{declaration}\n").as_bytes(), 14);
    let v = view.clone();
    rig.until("the diagnostic", |cx| v.read_with(cx, |v, _| !v.diagnostics_at(14).is_empty()));
    rig.cx.simulate_keystrokes("f1");
    shown(&mut rig, &view);
    let (_, text) = view.read_with(&rig.cx, |v, _| v.quick_doc()).unwrap();
    assert!(text.starts_with("cannot find value"), "{text:?}");
    assert!(text.contains(&format!("---\n{wrapped}\n{declaration}")), "{text:?}");
}

#[gpui_kit::test]
fn go_documentation_links_lead_to_the_documentation_of_what_they_name(cx: &mut TestAppContext) {
    let source = b"import \"example.com/store\"\nPrint(note)\n";
    let (mut rig, _) = rig_fake(cx, &[("a.fk", source), ("store.fk", b"one\nfn Note\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = source.windows(5).position(|w| w == b"Print").unwrap() + 2;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(at..at, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("f1");
    shown(&mut rig, &view);
    let text = |rig: &mut Rig| view.read_with(&rig.cx, |v, _| v.quick_doc().unwrap().1);
    assert!(text(&mut rig).starts_with("func shop.Print(n store.Note) error"), "{}", text(&mut rig));

    for link in ["quick-doc-signature", "quick-doc-prose"] {
        let bounds = rig.cx.debug_bounds(link).unwrap();
        // `Note` in the signature, and the start of the last line of the text.
        let to = if link == "quick-doc-signature" {
            let char = bounds.size.width / "func shop.Print(n store.Note) error".len() as f32;
            gpui_kit::point(bounds.left() + char * 26., bounds.center().y)
        } else {
            gpui_kit::point(bounds.left() + gpui_kit::px(20.), bounds.bottom() - gpui_kit::px(14.))
        };
        rig.cx.simulate_click(to, Default::default());
        let v = view.clone();
        rig.until_clocked("the documentation of Note", |cx| {
            v.read_with(cx, |v, _| v.quick_doc().is_some_and(|(_, t)| t.contains("docs of Note")))
        });
        let back = rig.cx.debug_bounds("quick-doc-back").unwrap();
        rig.cx.simulate_click(back.center(), Default::default());
        rig.cx.run_until_parked();
        assert!(text(&mut rig).starts_with("func shop.Print"), "Back returns");
        assert!(rig.cx.debug_bounds("quick-doc-back").is_none());
    }
}

#[gpui_kit::test]
fn expression_type_info_shows_the_signature_without_the_documentation(cx: &mut TestAppContext) {
    let (mut rig, view) = open_source(cx, b"let value = 1;\nfn helper() {}\n", 19);
    rig.cx.simulate_keystrokes("ctrl-shift-p");
    shown(&mut rig, &view);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.quick_doc()), Some((false, "fn helper()".to_owned())));
}
