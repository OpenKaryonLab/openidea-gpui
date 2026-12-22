//! The Endpoints tool window and the gutter icon of a Spring mapping: the list, its filters, the generated request,
//! Find Clients and Actions for URL.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_gpui::decor::{self, MarkKind};
use ide_gpui::endpoints::{EndpointsPanel, REQUESTS_FILE};
use ide_gpui::workspace::ToolId;

const ORDERS: &str = "orders/src/main/java/shop/OrderController.java";
const CALLER: &str = "web/src/main/java/web/OrderClient.java";

fn files() -> Vec<(&'static str, &'static [u8])> {
    vec![
        (
            ORDERS,
            b"package shop;\n\n@RestController\n@RequestMapping(\"/orders\")\npublic class OrderController {\n    @GetMapping(\"/{id}\")\n    public Order one(@PathVariable long id) { return null; }\n\n    @PostMapping\n    public void add(@RequestBody Order order) { }\n}\n",
        ),
        ("orders/src/main/resources/application.properties", b"server.port=8081\nspring.application.name=orders\n"),
        (
            CALLER,
            b"package web;\n\n@FeignClient(name = \"orders\")\npublic interface OrderClient {\n    @GetMapping(\"/orders/{id}\")\n    Order find(@PathVariable long id);\n}\n",
        ),
        ("server/app.js", b"const express = require('express');\nconst app = express();\napp.get('/health', (req, res) => res.send('ok'));\n"),
    ]
}

fn open_panel(rig: &mut Rig) -> Entity<EndpointsPanel> {
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Endpoints, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.endpoints());
    rig.until("the endpoints", |cx| panel.read_with(cx, |p, cx| p.shown(cx).len() >= 5));
    panel
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not shown")).center();
    rig.cx.simulate_click(at, Default::default());
}

fn active(cx: &mut VisualTestContext, ws: &Entity<ide_gpui::workspace::Workspace>) -> String {
    let path = ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()));
    path.map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default()
}

#[gpui_kit::test]
fn endpoints_are_listed_filtered_and_folded_and_their_request_is_generated(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files());
    rig.trust();
    let panel = open_panel(&mut rig);
    let shown = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.shown(cx));
    let all = ["orders", "POST /orders", "GET /orders/{id}", "server", "GET /health"];
    assert_eq!(shown(&rig), all);

    click(&mut rig, "endpoints-collapse");
    assert_eq!(shown(&rig), ["orders", "server"]);
    click(&mut rig, "endpoints-expand");
    assert_eq!(shown(&rig), all);
    click(&mut rig, "endpoints-by-file");
    assert_eq!(shown(&rig)[..2], ["orders", "OrderController.java"]);
    click(&mut rig, "endpoints-by-file");

    let search = panel.read_with(&rig.cx, |p, _| p.search().clone());
    rig.cx.update(|window, cx| search.update(cx, |s, cx| s.set_value("get order", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(shown(&rig), ["orders", "GET /orders/{id}"]);

    click(&mut rig, "endpoints-row-1");
    rig.until("the request", |cx| panel.read_with(cx, |p, _| p.request().is_some()));
    let request = panel.read_with(&rig.cx, |p, _| p.request().unwrap().to_owned());
    assert!(request.contains("GET http://localhost:8081/orders/{{id}}"), "{request}");

    rig.until("the button", |cx| cx.debug_bounds("endpoints-open").is_some());
    click(&mut rig, "endpoints-open");
    let ws = rig.ws.clone();
    rig.until("the generated requests", |cx| active(cx, &ws).ends_with(REQUESTS_FILE));
    // A second request goes below the first one, in the open editor.
    click(&mut rig, "endpoints-open");
    rig.until("the second request", |cx| {
        let text = ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).text(cx))).unwrap_or_default();
        text.matches("GET http://localhost:8081/orders/{{id}}").count() == 2
    });
}

#[gpui_kit::test]
fn a_spring_mapping_has_a_gutter_icon_that_finds_its_clients_and_can_be_turned_off(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files());
    rig.trust();
    let ws = rig.ws.clone();
    let path = rig.project().join(ORDERS);
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let rows = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            let marks = w.active_editor(cx).map(|v| v.read(cx).decor.marks.endpoints()).unwrap_or_default();
            marks.into_iter().map(|(row, _)| row).collect::<Vec<_>>()
        })
    };
    rig.until("the icons", |cx| rows(cx) == [5, 8]);

    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let slot = (0..9).find(|n| matches!(v.decor.marks.nth(5, *n).map(|m| m.kind), Some(MarkKind::Endpoint(_))));
            assert!(decor::icon_click(v, 5, slot.expect("the endpoint's icon"), cx));
        })
    });
    let chooser = ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.until("the actions", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.title().to_owned()), "GET /orders/{id}");
    rig.cx.update(|window, cx| {
        chooser.update(cx, |c, cx| {
            c.set_query("Find Clients", window, cx);
            c.pick(window, cx)
        })
    });
    rig.until("the only client", |cx| active(cx, &ws).ends_with(CALLER));

    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let path = rig.project().join(ORDERS);
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    rig.until("the controller again", |cx| rows(cx) == [5, 8]);
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "editor.gutterIconsDisabled".into(),
        "[\"springRequests\"]".into(),
    )
    .unwrap();
    backend.emit(ide_core::IdeEvent::SettingsChanged { key: "editor.gutterIconsDisabled".into() });
    rig.until("no icons", |cx| rows(cx).is_empty());
}
