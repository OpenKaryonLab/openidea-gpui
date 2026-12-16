//! The docs panel of a real gopls completion list follows `editor.completion.showDocumentation`, and gopls' inlay hint
//! categories follow `languages.go.inlayHints`, live and after a restart.
//! Runs on request (`-- --ignored`) with `OPENIDEA_GOPLS_BIN` set to the folder of the gopls binary; without it the tests return.

mod common;

use common::rig_prepared;
use gpui_kit::component::input::Position;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use ide_gpui::editor::DocView;
use ide_gpui::settings::{Draft, PageScope};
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

const HINTS_SOURCE: &str = "package main\n\nfunc Map[T any, U any](x T, f func(T) U) U { return f(x) }\n\nconst K = 1 << 3\n\n\
    type P struct {\n\tA int\n\tB string\n}\n\nfunc main() {\n\tm := map[string]int{\"a\": 1}\n\tfor k, v := range m {\n\t\t_, _ = k, v\n\t}\n\
    \t_ = Map(1, func(i int) string { return \"\" })\n\t_ = P{1, \"x\"}\n}\n";

fn hints_session(cx: &mut TestAppContext, settings: &str) -> Option<(common::Rig, Entity<DocView>)> {
    let gopls = std::env::var("OPENIDEA_GOPLS_BIN").ok().filter(|d| std::path::Path::new(d).join("gopls").exists())?;
    let settings = settings.to_owned();
    let mut rig = rig_prepared(cx, &[], false, |project| {
        std::fs::write(project.join("go.mod"), "module demo\n\ngo 1.22\n").unwrap();
        std::fs::write(project.join("main.go"), HINTS_SOURCE).unwrap();
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("settings.toml"), settings).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        // SAFETY: the tests of this binary run one at a time (`--test-threads=1`); PATH is read when the project opens.
        unsafe { std::env::set_var("PATH", format!("{gopls}:{}", path.to_string_lossy())) };
    });
    rig.trust();
    let file = rig.project().join("main.go");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    Some((rig, view))
}

/// The labels gopls sends for the whole file now, sorted; a failed request is an error.
fn hint_labels(rig: &mut common::Rig, view: &Entity<DocView>) -> Result<Vec<String>, String> {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    let sink = answer.clone();
    rig.cx.update(|_, cx| {
        let task = backend.call_trusted(cx, move |host, w| async move {
            let range = ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(18, 1));
            ide_host::ops::lsp::lsp_inlay_hints(&host, &w, doc, range).await
        });
        cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
    });
    rig.until("an inlay hint answer", |_| answer.borrow().is_some());
    let got = answer.borrow_mut().take().unwrap();
    let mut labels: Vec<String> = got.map_err(|e| format!("{e:?}"))?.into_iter().map(|h| h.label).collect();
    labels.sort();
    Ok(labels)
}

/// The labels the open view holds, sorted.
fn view_labels(rig: &mut common::Rig, view: &Entity<DocView>) -> Vec<String> {
    rig.cx.run_until_parked();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let mut labels: Vec<String> =
        state.read_with(&rig.cx, |s, _| s.inlay_hints().iter().map(|h| h.label.to_string()).collect());
    labels.sort();
    labels
}

/// The open view holds `expected` without an edit or a reopen.
fn view_shows(rig: &mut common::Rig, view: &Entity<DocView>, expected: &[&str]) {
    let mut expected: Vec<String> = expected.iter().map(|l| l.to_string()).collect();
    expected.sort();
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        rig.cx.executor().advance_clock(Duration::from_millis(500));
        let got = view_labels(rig, view);
        if got == expected {
            return;
        }
        assert!(Instant::now() < end, "the view held {got:?}, wanted {expected:?}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Asks gopls until it answers `expected`; gopls loads the module first.
fn hints_become(rig: &mut common::Rig, view: &Entity<DocView>, expected: &[&str]) {
    let mut expected: Vec<String> = expected.iter().map(|l| l.to_string()).collect();
    expected.sort();
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let got = hint_labels(rig, view);
        if got.as_ref() == Ok(&expected) {
            return;
        }
        assert!(Instant::now() < end, "gopls hints stayed {got:?}, wanted {expected:?}");
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn apply_go_hints(rig: &mut common::Rig, edits: &[(&str, bool)]) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let draft = rig.cx.update(|_, cx| cx.new(|_| Draft::new(backend)));
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            for (name, on) in edits {
                d.set(&format!("languages.go.inlayHints.{name}"), serde_json::json!(on), PageScope::Global, cx);
            }
        })
    });
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
    rig.cx.run_until_parked();
}

const RANGE: [&str; 2] = ["int", "string"];

#[gpui_kit::test]
#[ignore = "needs OPENIDEA_GOPLS_BIN"]
fn gopls_hint_categories_follow_the_settings_in_place(cx: &mut TestAppContext) {
    let toml = "[languages.go.inlayHints]\nrangeVariableTypes = true\nfunctionTypeParameters = true\n";
    let Some((mut rig, view)) = hints_session(cx, toml) else { return };
    hints_become(&mut rig, &view, &["= 8", RANGE[0], RANGE[1], "[int, string]"]);
    apply_go_hints(&mut rig, &[("rangeVariableTypes", false)]);
    hints_become(&mut rig, &view, &["= 8", "[int, string]"]);
    apply_go_hints(&mut rig, &[("functionTypeParameters", false), ("compositeLiteralFields", true)]);
    hints_become(&mut rig, &view, &["= 8", "A:", "B:"]);
    apply_go_hints(&mut rig, &[("constantValues", false), ("compositeLiteralFields", false)]);
    hints_become(&mut rig, &view, &[]);
}

#[gpui_kit::test]
#[ignore = "needs OPENIDEA_GOPLS_BIN"]
fn gopls_hint_categories_are_the_same_after_a_restart_with_the_saved_settings(cx: &mut TestAppContext) {
    let toml = "[languages.go.inlayHints]\nrangeVariableTypes = false\nfunctionTypeParameters = true\n";
    let Some((mut rig, view)) = hints_session(cx, toml) else { return };
    hints_become(&mut rig, &view, &["= 8", "[int, string]"]);
}

#[gpui_kit::test]
#[ignore = "needs OPENIDEA_GOPLS_BIN"]
fn the_open_view_follows_a_hint_toggle_without_an_edit(cx: &mut TestAppContext) {
    let toml = "[languages.go.inlayHints]\nrangeVariableTypes = true\n";
    let Some((mut rig, view)) = hints_session(cx, toml) else { return };
    view_shows(&mut rig, &view, &["= 8", "int", "string"]);
    apply_go_hints(&mut rig, &[("rangeVariableTypes", false)]);
    view_shows(&mut rig, &view, &["= 8"]);
}

#[gpui_kit::test]
#[ignore = "needs OPENIDEA_GOPLS_BIN"]
fn the_global_switch_hides_hints_gopls_still_sends(cx: &mut TestAppContext) {
    let toml = "[editor]\ninlayHints = false\n\n[languages.go.inlayHints]\nrangeVariableTypes = true\n";
    let Some((mut rig, view)) = hints_session(cx, toml) else { return };
    hints_become(&mut rig, &view, &["= 8", "int", "string"]);
    rig.cx.executor().advance_clock(Duration::from_secs(5));
    assert!(view_labels(&mut rig, &view).is_empty());
}
