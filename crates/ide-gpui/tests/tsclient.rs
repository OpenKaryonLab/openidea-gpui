//! Code › Generate TypeScript Client from a Kotlin controller: the preview, Copy, Insert into a new or an existing
//! `.ts` file (one undo step), a colliding declaration that blocks the insertion, and Cancel changing nothing.
//! Nothing runs: the handler and its DTOs are read from the project's Kotlin files.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::editor::DocView;
use std::path::{Path, PathBuf};

const CONTROLLER: &str = "package shop.web\n\nimport shop.model.NewItem\nimport shop.model.Order\n\n@RestController\n@RequestMapping(\"/api/orders\")\nclass OrderController(private val orders: OrderService) {\n    @PostMapping(\"/{id}/items\")\n    fun addItem(@PathVariable id: Long, @RequestBody item: NewItem): Order = orders.add(id, item)\n\n    fun helper(): Int = 1\n}\n";

const MODEL: &str = "package shop.model\n\ndata class NewItem(val sku: String, val qty: Int = 1)\n\ndata class Order(val id: Long, val items: List<NewItem>)\n";

const CLIENT: &str = "src/api/OrderClient.ts";

fn files(client: Option<&'static str>) -> Vec<(&'static str, &'static [u8])> {
    let mut files: Vec<(&str, &[u8])> = vec![
        ("src/main/kotlin/shop/web/OrderController.kt", CONTROLLER.as_bytes()),
        ("src/main/kotlin/shop/model/Models.kt", MODEL.as_bytes()),
    ];
    if let Some(text) = client {
        files.push((CLIENT, text.as_bytes()));
    }
    files
}

fn open(rig: &mut Rig, file: &Path) -> Entity<DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the text", |cx| state.read_with(cx, |s, _| s.text().len() > 0));
    view
}

fn text(rig: &Rig, view: &Entity<DocView>) -> String {
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is shown")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

/// Opens the controller (after the destination, when `open_client`), puts the caret in `addItem`, runs the action and
/// answers the destination prompt with its suggestion, `src/api/OrderClient.ts`; returns once the preview is up.
fn preview(rig: &mut Rig, open_client: bool) -> (Entity<DocView>, PathBuf) {
    let line_of = "fun addItem";
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let root = rig.project();
    if open_client {
        open(rig, &root.join(CLIENT));
    }
    let controller = open(rig, &root.join("src/main/kotlin/shop/web/OrderController.kt"));
    let row = CONTROLLER.lines().position(|l| l.contains(line_of)).unwrap() as u32;
    let state = controller.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(row, 8), window, cx);
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::tsclient::GenerateTypeScriptClient), cx));
    rig.until("the destination prompt", |cx| cx.debug_bounds("prompt-card").is_some());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Preview", window, cx)));
    rig.until("the preview", |cx| cx.debug_bounds("edit-preview").is_some());
    (controller, root.join(CLIENT))
}

#[gpui_kit::test]
fn a_caret_outside_a_handler_says_why_and_opens_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(None));
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let root = rig.project();
    let controller = open(&mut rig, &root.join("src/main/kotlin/shop/web/OrderController.kt"));
    let row = CONTROLLER.lines().position(|l| l.contains("fun helper")).unwrap() as u32;
    let state = controller.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(row, 8), window, cx);
    });
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::tsclient::GenerateTypeScriptClient), cx));
    let ws = rig.ws.clone();
    rig.until("the reason", |cx| {
        ws.read_with(cx, |w, cx| {
            w.overlay().read(cx).log().iter().any(|e| e.text.contains("Cannot generate a TypeScript client"))
        })
    });
    assert!(rig.cx.debug_bounds("prompt-card").is_none() && rig.cx.debug_bounds("edit-preview").is_none());
}

#[gpui_kit::test]
fn copy_puts_the_client_on_the_clipboard_and_cancel_writes_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(None));
    let (_, client) = preview(&mut rig, false);
    assert!(rig.cx.debug_bounds("edit-preview-row-0").is_some(), "the function row");
    click(&mut rig, "edit-preview-extra");
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default();
    assert!(copied.contains("export interface Transport {"), "{copied}");
    assert!(copied.contains("export interface NewItem {\n  sku: string;\n  qty: number;\n}"), "{copied}");
    assert!(copied.contains("export async function addItem(transport: Transport, id: number, item: NewItem)"));
    assert!(rig.cx.debug_bounds("edit-preview").is_some(), "Copy leaves the dialog open");

    click(&mut rig, "edit-preview-cancel");
    assert!(rig.cx.debug_bounds("edit-preview").is_none(), "Cancel closes the dialog");
    assert!(!client.exists(), "nothing is written");
}

#[gpui_kit::test]
fn insert_appends_to_an_existing_file_in_one_undo_step(cx: &mut TestAppContext) {
    let before = "export const base = \"/api\";\n";
    let mut rig = rig_with(cx, &files(Some(before)));
    let (_, client) = preview(&mut rig, true);
    click(&mut rig, "edit-preview-apply");
    rig.until("the dialog to close", |cx| cx.debug_bounds("edit-preview").is_none());

    let ts = open(&mut rig, &client);
    rig.until("the client in the file", |cx| {
        ts.read_with(cx, |v, cx| v.text(cx)).contains("export async function addItem")
    });
    let after = text(&rig, &ts);
    assert!(after.starts_with(before), "the old text stays first: {after}");
    assert!(after.contains("export interface Order {"), "{after}");

    let state = ts.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo", |cx| ts.read_with(cx, |v, cx| v.text(cx)) == before);
}

#[gpui_kit::test]
fn insert_creates_a_new_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(None));
    let (_, client) = preview(&mut rig, false);
    click(&mut rig, "edit-preview-apply");
    rig.until("the new file", |_| client.is_file());
    let ts = open(&mut rig, &client);
    let written = text(&rig, &ts);
    assert!(written.starts_with("export interface Transport {"), "{written}");
    assert!(written.contains("export interface Order {"), "{written}");
}

#[gpui_kit::test]
fn a_different_declaration_of_the_same_name_disables_the_insertion(cx: &mut TestAppContext) {
    let before = "export interface NewItem {\n  sku: number;\n}\n";
    let mut rig = rig_with(cx, &files(Some(before)));
    let (_, client) = preview(&mut rig, false);
    click(&mut rig, "edit-preview-apply");
    assert!(rig.cx.debug_bounds("edit-preview").is_some(), "the dialog stays open");
    assert_eq!(std::fs::read_to_string(&client).unwrap(), before, "the file is untouched");
    click(&mut rig, "edit-preview-extra");
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert!(copied.is_none_or(|t| !t.contains("addItem")), "Copy is refused too");
}

#[gpui_kit::test]
fn a_client_with_problems_can_be_neither_inserted_nor_copied(cx: &mut TestAppContext) {
    let flow = CONTROLLER.replace("): Order = orders.add(id, item)", "): Flow<Order> = orders.add(id, item)");
    let mut rig = rig_with(
        cx,
        &[
            ("src/main/kotlin/shop/web/OrderController.kt", flow.as_bytes()),
            ("src/main/kotlin/shop/model/Models.kt", MODEL.as_bytes()),
        ],
    );
    let (_, client) = preview(&mut rig, false);
    click(&mut rig, "edit-preview-apply");
    click(&mut rig, "edit-preview-extra");
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert!(copied.is_none_or(|t| !t.contains("addItem")), "Copy is refused");
    assert!(rig.cx.debug_bounds("edit-preview").is_some(), "the dialog stays open");
    assert!(!client.exists(), "nothing is written");
}
