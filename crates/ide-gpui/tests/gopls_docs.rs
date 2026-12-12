//! The docs panel of a real gopls completion list follows `editor.completion.showDocumentation`.
//! Runs on request (`-- --ignored`) with `OPENIDEA_GOPLS_BIN` set to the folder of the gopls binary; without it the tests return.

mod common;

use common::rig_prepared;
use gpui_kit::TestAppContext;
use gpui_kit::component::input::Position;
use std::time::{Duration, Instant};

fn docs_after_down(cx: &mut TestAppContext, setting: bool) -> Option<Vec<Option<String>>> {
    let gopls = std::env::var("OPENIDEA_GOPLS_BIN").ok().filter(|d| std::path::Path::new(d).join("gopls").exists())?;
    let mut rig = rig_prepared(cx, &[], false, |project| {
        std::fs::write(project.join("go.mod"), "module demo\n\ngo 1.21\n").unwrap();
        std::fs::write(project.join("main.go"), "package main\n\nimport \"fmt\"\n\nfunc main() {\n\tfmt.\n}\n")
            .unwrap();
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("settings.toml"), format!("[editor.completion]\nshowDocumentation = {setting}\n"))
            .unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        // SAFETY: the only test of this binary, and nothing else reads PATH before the project opens.
        unsafe { std::env::set_var("PATH", format!("{gopls}:{}", path.to_string_lossy())) };
    });
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let file = rig.project().join("main.go");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(5, 5), window, cx);
    });
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let end = Instant::now() + Duration::from_secs(120);
    // gopls loads the module first: wait for a hover before the first completion.
    loop {
        let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = answer.clone();
        rig.cx.update(|_, cx| {
            let task = backend.call_trusted(cx, move |host, w| async move {
                ide_host::ops::lsp::lsp_hover(&host, &w, ide_core::RequestId::next(), doc, ide_core::Pos::new(2, 9))
                    .await
            });
            cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
        });
        rig.until("a hover answer", |_| answer.borrow().is_some());
        let got = answer.borrow_mut().take().unwrap();
        if matches!(got, Ok(Some(_))) {
            break;
        }
        assert!(Instant::now() < end, "gopls never answered a hover");
        std::thread::sleep(Duration::from_secs(3));
    }
    loop {
        rig.cx.simulate_keystrokes("S");
        let until = Instant::now() + Duration::from_secs(8);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            rig.cx.executor().advance_clock(Duration::from_millis(100));
            rig.cx.run_until_parked();
            if state.read_with(&rig.cx, |s, _| s.completion_menu_state().items.len() > 3) {
                break;
            }
        }
        if state.read_with(&rig.cx, |s, _| s.completion_menu_state().items.len() > 3) {
            break;
        }
        assert!(Instant::now() < end, "gopls never listed fmt members");
        rig.cx.simulate_keystrokes("backspace");
    }
    let mut seen = Vec::new();
    for _ in 0..6 {
        rig.cx.simulate_keystrokes("down");
        let until = Instant::now() + Duration::from_secs(4);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            rig.cx.executor().advance_clock(Duration::from_millis(100));
            rig.cx.run_until_parked();
        }
        // What the panel renders: the documentation of the selected row.
        let doc = state.read_with(&rig.cx, |s, _| {
            let menu = s.completion_menu_state();
            menu.items.get(menu.selected).and_then(|i| i.documentation.clone()).map(|d| match d {
                lsp_types::Documentation::String(t) => t,
                lsp_types::Documentation::MarkupContent(m) => m.value,
            })
        });
        seen.push(doc);
    }
    Some(seen)
}

/// Whether a line outside the code fences reads as prose.
fn has_prose(doc: &str) -> bool {
    let mut fenced = false;
    doc.lines().any(|l| {
        if l.trim_start().starts_with("```") {
            fenced = !fenced;
            false
        } else {
            !fenced && !l.trim().is_empty()
        }
    })
}

#[gpui_kit::test]
#[ignore = "needs OPENIDEA_GOPLS_BIN"]
fn gopls_docs_show_when_the_setting_is_on(cx: &mut TestAppContext) {
    let Some(seen) = docs_after_down(cx, true) else { return };
    assert!(seen.iter().all(|d| d.as_ref().is_some_and(|d| !d.trim().is_empty())), "{seen:#?}");
    assert!(seen.iter().flatten().any(|d| has_prose(d)), "{seen:#?}");
}

#[gpui_kit::test]
#[ignore = "needs OPENIDEA_GOPLS_BIN"]
fn gopls_docs_stay_hidden_when_the_setting_is_off(cx: &mut TestAppContext) {
    let Some(seen) = docs_after_down(cx, false) else { return };
    assert!(seen.iter().all(Option::is_none), "{seen:#?}");
}
