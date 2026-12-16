//! JSON to Go Struct: the action starts from the selected JSON (never the clipboard), shows the types with editable
//! names, asks for a type for each field the sample leaves open, and Insert adds the code and the import it needs as
//! one undo step; cancelling or a sample that does not read writes nothing, and the ordinary paste is unchanged.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::Paste;
use gpui_kit::{Action as _, ClipboardItem, Entity, Modifiers, TestAppContext};
use ide_gpui::editor::DocView;
use ide_gpui::gojson::JsonToGoStruct;
use ide_gpui::jsonstructs::JsonStructsDialog;

const JSON: &str =
    r#"{"user_id": 1, "profile": {"name": "Ann"}, "extra": null, "items": [{"sku": "a", "price": 1.5}, {"sku": "b"}]}"#;

fn source(json: &str) -> String {
    format!(
        "package main\n\nimport (\n\t\"fmt\"\n)\n\nvar _ = fmt.Sprint\n\nvar sample = `{json}`\n\nfunc main() {{}}\n"
    )
}

fn open(cx: &mut TestAppContext, text: &str, select: Option<&str>, clipboard: &str) -> Rig {
    let mut rig = rig_with(cx, &[("go.mod", b"module x\n\ngo 1.21\n"), ("main.go", text.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("main.go");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    let range = match select {
        Some(s) => text.find(s).map(|at| at..at + s.len()).expect("the selection is in the text"),
        None => text.find("func main").map(|at| at - 1..at - 1).unwrap(),
    };
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(range, cx)));
    let clipboard = ClipboardItem::new_string(clipboard.to_owned());
    rig.cx.update(|_, cx| cx.write_to_clipboard(clipboard));
    rig
}

fn view(rig: &Rig) -> Entity<DocView> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

fn text(rig: &Rig) -> String {
    view(rig).read_with(&rig.cx, |v, cx| v.text(cx))
}

fn dialog(rig: &Rig) -> Option<Entity<JsonStructsDialog>> {
    rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<JsonStructsDialog>())
}

fn start(rig: &mut Rig) -> Entity<JsonStructsDialog> {
    rig.cx.update(|window, cx| window.dispatch_action(JsonToGoStruct.boxed_clone(), cx));
    let ws = rig.ws.clone();
    rig.until("the dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<JsonStructsDialog>().is_some()));
    let dialog = dialog(rig).unwrap();
    rig.until("the preview", |cx| dialog.read_with(cx, |d, _| !d.code().is_empty() || d.error().is_some()));
    dialog
}

fn start_with(rig: &mut Rig) -> Entity<JsonStructsDialog> {
    rig.cx.update(|window, cx| window.dispatch_action(JsonToGoStruct.boxed_clone(), cx));
    let ws = rig.ws.clone();
    rig.until("the dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<JsonStructsDialog>().is_some()));
    dialog(rig).unwrap()
}

fn click(rig: &mut Rig, selector: impl Into<String>) {
    let selector: &'static str = Box::leak(selector.into().into_boxed_str());
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}")).center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
}

fn name_at(rig: &Rig, dialog: &Entity<JsonStructsDialog>, name: &str) -> usize {
    dialog.read_with(&rig.cx, |d, cx| d.names(cx)).iter().position(|n| n == name).unwrap()
}

#[gpui_kit::test]
fn the_selected_json_becomes_structs_after_every_open_field_has_a_type_and_one_undo_removes_them(
    cx: &mut TestAppContext,
) {
    let original = source(JSON);
    let mut rig = open(cx, &original, Some(JSON), "not json, and never read");
    let dialog = start(&mut rig);
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.json().read(cx).value().to_string()), JSON);
    assert!(!dialog.read_with(&rig.cx, |d, _| d.ready()), "the null-only field needs a type");
    let open_fields = dialog.read_with(&rig.cx, |d, _| d.open_fields().to_vec());
    assert_eq!(open_fields.len(), 1);
    let (object, field, options) = open_fields[0];
    assert_eq!(options.first(), Some(&"any"));

    click(&mut rig, "json-structs-insert");
    assert!(self::dialog(&rig).is_some() && text(&rig) == original, "Insert stays disabled until the type is chosen");

    let person = name_at(&rig, &dialog, "Profile");
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.rename(person, "Person", window, cx)));
    let raw = options.iter().position(|o| *o == "json.RawMessage").unwrap();
    click(&mut rig, &format!("json-structs-choice-{object}-{field}-{raw}"));
    assert!(dialog.read_with(&rig.cx, |d, _| d.ready()));
    let code = dialog.read_with(&rig.cx, |d, _| d.code().to_owned());
    for line in [
        "type Root struct {",
        "UserID  int64",
        "`json:\"user_id\"`",
        "Profile Person",
        "Extra   json.RawMessage",
        "Items   []Item",
        "Price *float64 `json:\"price,omitempty\"`",
        "type Person struct {",
    ] {
        let squeezed = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(squeezed(&code).contains(&squeezed(line)), "{line}\n{code}");
    }
    assert_eq!(text(&rig), original, "nothing is written before Insert");

    click(&mut rig, "json-structs-insert");
    assert!(self::dialog(&rig).is_none());
    let after = text(&rig);
    assert!(after.starts_with("package main\n\nimport (\n\t\"encoding/json\"\n\t\"fmt\"\n)\n\nvar _"), "{after}");
    assert!(after.contains(&code), "{after}");
    let (head, tail) = after.split_once(&code).unwrap();
    assert!(head.ends_with("\n\n") && tail.starts_with("\nfunc main() {}\n"), "{after}");
    let selection = view(&rig).read_with(&rig.cx, |v, cx| v.state.read(cx).selected_range());
    assert_eq!(selection, head.len() + code.len()..head.len() + code.len(), "the caret follows the inserted code");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), original, "one undo removes the import and the types");
}

#[gpui_kit::test]
fn without_selected_json_the_field_is_empty_and_the_clipboard_is_not_read(cx: &mut TestAppContext) {
    let original = source(JSON);
    let mut rig = open(cx, &original, None, JSON);
    rig.cx.update(|window, cx| window.dispatch_action(JsonToGoStruct.boxed_clone(), cx));
    let ws = rig.ws.clone();
    rig.until("the dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<JsonStructsDialog>().is_some()));
    let dialog = dialog(&rig).unwrap();
    rig.cx.run_until_parked();
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.json().read(cx).value().to_string()), "");
    assert!(dialog.read_with(&rig.cx, |d, _| d.code().is_empty() && d.error().is_none()));
    assert!(rig.cx.debug_bounds("json-structs-error").is_none());
    click(&mut rig, "json-structs-insert");
    assert!(self::dialog(&rig).is_some() && text(&rig) == original);
}

#[gpui_kit::test]
fn cancel_and_escape_write_nothing_and_json_that_does_not_read_shows_its_position(cx: &mut TestAppContext) {
    let original = source(JSON);
    let mut rig = open(cx, &original, None, "");
    rig.cx.update(|window, cx| window.dispatch_action(JsonToGoStruct.boxed_clone(), cx));
    let ws = rig.ws.clone();
    rig.until("the dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<JsonStructsDialog>().is_some()));
    let dialog = dialog(&rig).unwrap();
    rig.cx.simulate_input("1 2");
    rig.until("the error", |cx| dialog.read_with(cx, |d, _| d.error().is_some()));
    let error = dialog.read_with(&rig.cx, |d, _| d.error().cloned()).unwrap();
    assert_eq!((error.line, error.column), (1, 3));
    assert!(rig.cx.debug_bounds("json-structs-error").is_some());
    click(&mut rig, "json-structs-insert");
    assert!(self::dialog(&rig).is_some() && text(&rig) == original);
    click(&mut rig, "json-structs-cancel");
    assert!(self::dialog(&rig).is_none());
    assert_eq!(text(&rig), original);
    let again = start_with(&mut rig);
    drop(again);
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(self::dialog(&rig).is_none());
    assert_eq!(text(&rig), original, "no edit, so nothing in the undo history either");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), original);
}

#[gpui_kit::test]
fn ordinary_paste_still_pastes_the_text_as_it_is(cx: &mut TestAppContext) {
    let original = source(JSON);
    let mut rig = open(cx, &original, None, JSON);
    rig.cx.dispatch_action(Paste);
    rig.cx.run_until_parked();
    assert!(dialog(&rig).is_none());
    assert_eq!(text(&rig), original.replacen("\n\nfunc main", &format!("\n{JSON}\nfunc main"), 1));
}
