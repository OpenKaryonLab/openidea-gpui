//! Paste JSON as Structs: the action takes the clipboard's JSON, shows the types with editable names and the code to
//! insert, and Insert adds it at the caret's place as one undo step; cancelling or a sample that does not read
//! writes nothing, and the ordinary paste still pastes the text as it is.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::Paste;
use gpui_kit::{Action as _, ClipboardItem, Entity, Modifiers, TestAppContext};
use ide_gpui::editor::DocView;
use ide_gpui::jsonstructs::{JsonStructsDialog, PasteJsonAsStructs};

const SERDE: &[u8] = b"[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\n";
const PLAIN: &[u8] = b"[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const MAIN: &str = "use std::fmt;\n\nfn main() {}\n";
const BLANK_LINE: usize = 14;
const JSON: &str =
    r#"{"id": 1, "type": "user", "profile": {"name": "Ann"}, "items": [{"sku": "a", "price": 1.5}, {"sku": "b"}]}"#;

fn open(cx: &mut TestAppContext, cargo: &[u8], clipboard: &str) -> Rig {
    let mut rig = rig_with(cx, &[("Cargo.toml", cargo), ("src/main.rs", MAIN.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(BLANK_LINE..BLANK_LINE, cx)));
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
    rig.cx.update(|window, cx| window.dispatch_action(PasteJsonAsStructs.boxed_clone(), cx));
    let ws = rig.ws.clone();
    rig.until("the dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<JsonStructsDialog>().is_some()));
    let dialog = dialog(rig).unwrap();
    rig.until("the preview", |cx| dialog.read_with(cx, |d, _| !d.code().is_empty() || d.error().is_some()));
    dialog
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}")).center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn insert_adds_the_renamed_types_as_one_edit_and_one_undo_removes_them(cx: &mut TestAppContext) {
    let mut rig = open(cx, SERDE, JSON);
    let dialog = start(&mut rig);
    let code = dialog.read_with(&rig.cx, |d, _| d.code().to_owned());
    for line in [
        "pub struct Root {",
        "pub r#type: String,",
        "pub profile: Profile,",
        "pub items: Vec<Item>,",
        "pub price: Option<f64>,",
        "serde::Deserialize",
    ] {
        assert!(code.contains(line), "{line}\n{code}");
    }
    let at = dialog.read_with(&rig.cx, |d, cx| d.names(cx)).iter().position(|n| n == "Profile").unwrap();
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.rename(at, "Person", window, cx)));
    let code = dialog.read_with(&rig.cx, |d, _| d.code().to_owned());
    assert!(code.contains("pub profile: Person,") && code.contains("pub struct Person {"), "{code}");
    assert!(!code.contains("Profile"), "{code}");
    assert_eq!(text(&rig), MAIN, "nothing is written before Insert");

    click(&mut rig, "json-structs-insert");
    assert!(self::dialog(&rig).is_none());
    assert_eq!(text(&rig), format!("use std::fmt;\n\n{code}\nfn main() {{}}\n"));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), MAIN, "one undo");
}

#[gpui_kit::test]
fn cancel_and_escape_write_nothing(cx: &mut TestAppContext) {
    let mut rig = open(cx, SERDE, JSON);
    start(&mut rig);
    click(&mut rig, "json-structs-cancel");
    assert!(dialog(&rig).is_none());
    assert_eq!(text(&rig), MAIN);
    start(&mut rig);
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(dialog(&rig).is_none());
    assert_eq!(text(&rig), MAIN);
}

#[gpui_kit::test]
fn json_that_does_not_read_shows_its_position_and_cannot_be_inserted(cx: &mut TestAppContext) {
    let mut rig = open(cx, SERDE, "{\n  \"a\": 1,\n  \"b\": tru\n}");
    let dialog = start(&mut rig);
    let error = dialog.read_with(&rig.cx, |d, _| d.error().cloned()).unwrap();
    assert_eq!((error.line, error.column), (3, 8));
    assert!(rig.cx.debug_bounds("json-structs-error").is_some());
    assert!(!dialog.read_with(&rig.cx, |d, _| d.ready()));
    click(&mut rig, "json-structs-insert");
    assert_eq!(text(&rig), MAIN);
    assert!(self::dialog(&rig).is_some(), "the dialog stays open");
}

#[gpui_kit::test]
fn a_bad_type_name_is_an_error_that_disables_insert(cx: &mut TestAppContext) {
    let mut rig = open(cx, SERDE, JSON);
    let dialog = start(&mut rig);
    let names = dialog.read_with(&rig.cx, |d, cx| d.names(cx));
    let (a, b) = (names.iter().position(|n| n == "Profile").unwrap(), names.iter().position(|n| n == "Item").unwrap());
    for name in ["Item", "String", "type", "9x"] {
        rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.rename(a, name, window, cx)));
        assert!(!dialog.read_with(&rig.cx, |d, _| d.ready()), "{name}");
    }
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.rename(a, "Person", window, cx)));
    assert!(dialog.read_with(&rig.cx, |d, _| d.ready()));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.rename(b, "main_fn", window, cx)));
    assert!(dialog.read_with(&rig.cx, |d, _| d.ready()), "a lowercase type name is valid, only unusual");
    click(&mut rig, "json-structs-cancel");
    assert_eq!(text(&rig), MAIN);
}

#[gpui_kit::test]
fn serde_is_offered_only_where_the_crate_has_it(cx: &mut TestAppContext) {
    let mut rig = open(cx, PLAIN, JSON);
    let dialog = start(&mut rig);
    assert!(!dialog.read_with(&rig.cx, |d, _| d.option_on()));
    let code = dialog.read_with(&rig.cx, |d, _| d.code().to_owned());
    assert!(code.contains("#[derive(Debug, Clone)]") && !code.contains("serde"), "{code}");
    assert!(rig.cx.debug_bounds("json-structs-option").is_some());
    click(&mut rig, "json-structs-option");
    assert!(!dialog.read_with(&rig.cx, |d, _| d.option_on()), "a disabled option stays off");
}

#[gpui_kit::test]
fn ordinary_paste_still_pastes_the_text_as_it_is(cx: &mut TestAppContext) {
    let mut rig = open(cx, SERDE, JSON);
    rig.cx.dispatch_action(Paste);
    rig.cx.run_until_parked();
    assert!(dialog(&rig).is_none());
    assert_eq!(text(&rig), format!("use std::fmt;\n{JSON}\nfn main() {{}}\n"));
}

#[gpui_kit::test]
fn a_key_named_self_opens_with_insert_enabled(cx: &mut TestAppContext) {
    let mut rig = open(cx, SERDE, r#"{"self": {"href": "x"}}"#);
    let dialog = start(&mut rig);
    assert!(dialog.read_with(&rig.cx, |d, _| d.ready()));
    let code = dialog.read_with(&rig.cx, |d, _| d.code().to_owned());
    assert!(code.contains("struct SelfType"), "{code}");
}
