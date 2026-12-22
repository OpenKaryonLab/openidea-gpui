//! The LSP Console: opened from the language server popup, it records a server's requests once tracing is on.

mod common;

use common::rig_fake;
use gpui_kit::{Modifiers, TestAppContext};
use ide_core::{Pos, Range};
use ide_gpui::workspace::ToolId;
use std::time::Duration;

#[gpui_kit::test]
fn the_console_opens_from_the_servers_popup_and_traces_when_asked(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let doc = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.doc);
    let click = |rig: &mut common::Rig, selector: &'static str| {
        rig.until(selector, |cx| cx.debug_bounds(selector).is_some());
        let at = rig.cx.debug_bounds(selector).unwrap();
        rig.cx.simulate_click(at.center(), Modifiers::default());
        rig.cx.run_until_parked();
    };

    click(&mut rig, "status-servers");
    click(&mut rig, "servers-console");
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.lsp_console());
    rig.until("the server", |cx| panel.read_with(cx, |p, _| p.chosen.is_some()));
    assert!(rig.cx.debug_bounds("lspconsole-trace").is_some());
    assert!(!panel.read_with(&rig.cx, |p, _| p.tracing()), "off until asked");

    click(&mut rig, "lspconsole-trace");
    rig.until("tracing", |cx| panel.read_with(cx, |p, _| p.tracing()));

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let range = Range { start: Pos::new(0, 0), end: Pos::new(0, 5) };
    rt.block_on(ide_host::ops::lsp::lsp_inlay_hints(&backend.host, &backend.window, doc, range)).unwrap();
    let executor = rig.cx.executor();
    rig.until("a request in the trace", |cx| {
        executor.advance_clock(Duration::from_millis(600));
        panel.read_with(cx, |p, _| {
            p.trace.as_ref().is_some_and(|t| t.rows.iter().any(|r| r.method == "textDocument/inlayHint"))
        })
    });

    rig.cx.update(|window, _| window.refresh());
    rig.until("the rows", |cx| cx.debug_bounds("lspconsole-time").is_some());
    let time = rig.cx.debug_bounds("lspconsole-time").unwrap();
    assert!(time.size.height <= ide_gpui::theme::metrics::row(), "the time stays on one line: {time:?}");

    // Hidden, the window stops reading.
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::Problems, window, cx)));
    rig.until("the poll to stop", |cx| {
        executor.advance_clock(Duration::from_millis(600));
        !panel.read_with(cx, |p, _| p.polling())
    });
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::LspConsole, window, cx)));

    let old: Vec<u64> = panel.read_with(&rig.cx, |p, _| {
        let rows = &p.trace.as_ref().unwrap().rows;
        rows.iter().filter(|r| r.method == "textDocument/inlayHint").map(|r| r.started.to_bits()).collect()
    });
    assert!(!old.is_empty());
    click(&mut rig, "lspconsole-clear");
    rig.until("the old rows gone", |cx| {
        panel.read_with(cx, |p, _| {
            p.trace.as_ref().is_some_and(|t| t.rows.iter().all(|r| !old.contains(&r.started.to_bits())))
        })
    });
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.lsp_console()).read_with(&rig.cx, |p, _| p.tracing()));
}

#[gpui_kit::test]
fn a_console_opened_before_any_server_fills_in_when_one_starts(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::LspConsole, window, cx)));
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.lsp_console());
    rig.until("the first read", |cx| panel.read_with(cx, |p, _| p.loaded()));
    assert!(panel.read_with(&rig.cx, |p, _| p.servers.is_empty()));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the server in the console", |cx| panel.read_with(cx, |p, _| p.chosen.is_some()));
}
