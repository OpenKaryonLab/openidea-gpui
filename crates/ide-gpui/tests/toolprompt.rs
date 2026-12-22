//! A language server the host cannot find is offered for install, and one that needs a newer JDK offers the download.

mod common;

use common::rig;
use gpui_kit::TestAppContext;
use ide_core::event::ServerStatus;
use ide_core::{IdeEvent, ServerId};
use ide_host::ops;
use std::cell::RefCell;
use std::rc::Rc;

fn server(name: &str, status: ServerStatus, message: Option<&str>) -> IdeEvent {
    IdeEvent::LanguageServer {
        server: ServerId::next(),
        name: name.into(),
        label: None,
        status,
        message: message.map(Into::into),
    }
}

fn actions(rig: &common::Rig) -> Vec<(String, Vec<&'static str>)> {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| {
        o.balloons().iter().map(|e| (e.text.clone(), e.actions.iter().map(|a| a.0).collect())).collect()
    })
}

#[gpui_kit::test]
fn a_missing_server_offers_its_install_and_a_missing_jdk_offers_the_download(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let listed = Rc::new(RefCell::new(None));
    let sink = listed.clone();
    rig.cx.update(|_, cx| {
        let task = backend.call(cx, |host, w| async move { ops::tools::tools_list(&host, &w).await });
        cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
    });
    rig.until("the tool list", |_| listed.borrow().is_some());
    let tools = listed.borrow_mut().take().unwrap().unwrap();
    let tool = tools
        .iter()
        .find(|t| {
            t.kind == ide_tools::ToolKind::LanguageServer
                && ide_gpui::toolprompt::installable(&tools, &t.name, &Default::default()).is_some()
        })
        .expect("a language server that is missing and installable");

    backend.emit(server(&tool.name, ServerStatus::Missing, None));
    let ws = rig.ws.clone();
    rig.until("the install balloon", |cx| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|e| e.actions.iter().any(|a| a.0 == "Install")))
    });
    let shown = actions(&rig);
    assert!(shown[0].0.contains(&tool.display_name) && shown[0].0.contains("is not installed"), "{shown:?}");

    backend.emit(server("jdtls", ServerStatus::Misconfigured, Some("jdtls needs JDK 21 or newer to run (found none)")));
    rig.until("the JDK balloon", |cx| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|e| e.actions.iter().any(|a| a.0 == "Download JDK")))
    });
    assert!(actions(&rig).iter().any(|(text, _)| text.contains("jdtls needs JDK 21")));
}

#[gpui_kit::test]
fn a_warning_of_a_running_server_is_shown_once(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let warning = |message: &str| IdeEvent::LanguageServerWarning {
        name: "vtsls".into(),
        message: message.into(),
        install_tool: String::new(),
    };
    for message in ["found node_modules above", "found node_modules above", "another"] {
        backend.emit(warning(message));
    }
    let ws = rig.ws.clone();
    rig.until("the last balloon", |cx| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|e| e.text == "vtsls: another"))
    });
    let shown = actions(&rig);
    assert_eq!(shown.iter().filter(|(text, _)| text == "vtsls: found node_modules above").count(), 1, "{shown:?}");
}
