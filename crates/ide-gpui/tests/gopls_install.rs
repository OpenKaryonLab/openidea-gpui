//! Install from the "gopls is not installed" balloon starts gopls for the open Go file: a real `go install` into the
//! app's tools folder, then a real hover. Needs `go` and the module proxy, so it runs on request:
//! `GOMODCACHE=<dir> cargo test -p ide-gpui --test gopls_install -- --ignored`.

mod common;

use common::rig_prepared;
use gpui_kit::TestAppContext;
use ide_core::{Pos, RequestId};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[gpui_kit::test]
#[ignore = "installs gopls over the network"]
fn installing_gopls_from_the_balloon_starts_it_for_the_open_file(cx: &mut TestAppContext) {
    let mut rig = rig_prepared(cx, &[], false, |project| {
        let copy = std::process::Command::new("cp")
            .arg("-R")
            .arg("/private/tmp/gpui-check/projects.orig/goshop/.")
            .arg(project)
            .status()
            .unwrap();
        assert!(copy.success());
        // What `main` does at start: the app's tools folder is on PATH before anything is installed there.
        let data = project.parent().unwrap().join("data");
        let path = std::env::var_os("PATH").unwrap_or_default();
        // SAFETY: the only test of this binary, and nothing else reads PATH before the project opens.
        unsafe { std::env::set_var("PATH", ide_tools::path_with_tools(&data, &path)) };
    });
    rig.trust();
    let file = rig.project().join("shop/pkg/money/money.go");
    let opened = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(opened, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the install balloon", |cx| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|e| e.actions.iter().any(|a| a.0 == "Install")))
    });
    let install = {
        let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
        overlay.read_with(&rig.cx, |o, _| {
            o.balloons().iter().flat_map(|e| e.actions.iter()).find(|a| a.0 == "Install").unwrap().1.clone()
        })
    };
    rig.cx.update(|window, cx| install(window, cx));

    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let end = Instant::now() + Duration::from_secs(240);
    let hover = loop {
        let answer = Rc::new(RefCell::new(None));
        let sink = answer.clone();
        rig.cx.update(|_, cx| {
            let task = backend.call_trusted(cx, move |host, w| async move {
                ide_host::ops::lsp::lsp_hover(&host, &w, RequestId::next(), doc, Pos::new(12, 6)).await
            });
            cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
        });
        rig.until("a hover answer", |_| answer.borrow().is_some());
        if let Ok(Some(hover)) = answer.borrow_mut().take().unwrap() {
            break hover;
        }
        assert!(Instant::now() < end, "gopls never answered a hover after the install");
        std::thread::sleep(Duration::from_secs(5));
    };
    let text = format!("{hover:?}");
    assert!(text.contains("Sum"), "{text}");
}
