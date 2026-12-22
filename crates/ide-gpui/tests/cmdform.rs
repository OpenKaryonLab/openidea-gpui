//! A language server's command that asks for input first (gopls' interactive refactorings): its fields are asked one
//! by one, a rejected answer again, and the command runs with the answers.

mod common;

use common::{Rig, rig_fake_with};
use gpui_kit::component::input::CodeActionProvider as _;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;
use std::time::Duration;

/// The fake server under gopls' name, `ask.fk` open and its Ask First action started.
fn asking(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    let files: [(&str, &[u8]); 2] = [("ask.fk", b"ask me\n"), ("other.fk", b"fn b() {}\n")];
    let (mut rig, _) = rig_fake_with(cx, &files, |project| {
        let file = project.join("../config/languages/fake.toml");
        let text = std::fs::read_to_string(&file).unwrap().replace("\"fake-ls\"", "\"gopls\"");
        std::fs::write(file, text).unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("ask.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let fixes = state.read_with(&rig.cx, |s, _| s.lsp().code_action_providers[0].clone());
    let found = std::rc::Rc::new(std::cell::RefCell::new(None));
    let executor = rig.cx.executor();
    rig.until("the action", |cx| {
        executor.advance_clock(Duration::from_millis(100));
        if found.borrow().is_none() {
            let (fixes, state, found) = (fixes.clone(), state.clone(), found.clone());
            cx.update(|window, cx| {
                let asked = fixes.code_actions(state, 0..0, window, cx);
                cx.spawn(async move |_| {
                    let list = asked.await.unwrap_or_default();
                    *found.borrow_mut() = list.into_iter().find(|a| a.title == "Ask first");
                })
                .detach();
            });
        }
        cx.run_until_parked();
        found.borrow().is_some()
    });
    let action = found.borrow_mut().take().unwrap();
    rig.cx.update(|window, cx| fixes.perform_code_action(state, action, false, window, cx).detach());
    (rig, view)
}

fn chooser_open(rig: &mut Rig, title: &str) {
    let ws = rig.ws.clone();
    let executor = rig.cx.executor();
    rig.until(title, |cx| {
        executor.advance_clock(Duration::from_millis(50));
        ws.read_with(cx, |w, cx| {
            let c = w.chooser().read(cx);
            c.is_open() && c.title() == title && !c.labels().is_empty()
        })
    });
}

fn labels(rig: &Rig) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.chooser().read(cx).labels())
}

fn prompt(rig: &mut Rig, body: &str) {
    let ws = rig.ws.clone();
    let executor = rig.cx.executor();
    rig.until("the text question", |cx| {
        executor.advance_clock(Duration::from_millis(50));
        ws.read_with(cx, |w, cx| {
            let o = w.overlay().read(cx);
            o.title() == Some("New name") && o.body() == Some(body)
        })
    });
}

fn answer(rig: &mut Rig, text: &str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        let input = overlay.read(cx).input().unwrap().clone();
        input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
        overlay.update(cx, |o, cx| o.choose("OK", window, cx));
    });
}

#[gpui_kit::test]
fn every_field_is_asked_and_the_command_runs_with_the_answers(cx: &mut TestAppContext) {
    let (mut rig, _view) = asking(cx);
    chooser_open(&mut rig, "Naming");
    assert_eq!(labels(&rig), ["snake_case", "camelCase"]);
    rig.cx.simulate_keystrokes("down enter");

    // The server lists the entries for the typed text.
    chooser_open(&mut rig, "Interface");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("writ", window, cx)));
    let (executor, c) = (rig.cx.executor(), chooser.clone());
    rig.until("the searched entry", |cx| {
        executor.advance_clock(Duration::from_millis(50));
        c.read_with(cx, |c, _| c.labels() == ["interface io.Writer"])
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");

    // A new file, by its path in the project.
    chooser_open(&mut rig, "Destination");
    assert_eq!(labels(&rig), ["ask.fk", "other.fk"]);
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("sub dir/new.fk", window, cx)));
    rig.cx.simulate_keystrokes("enter");

    prompt(&mut rig, "");
    answer(&mut rig, "taken");
    prompt(&mut rig, "the name is taken");
    answer(&mut rig, "fresh");

    let log = rig.dir.path().join("fake_ls.log");
    let ran = || std::fs::read_to_string(&log).unwrap().lines().find_map(|l| l.strip_prefix("workspace/executeCommand ").map(str::to_owned));
    let executor = rig.cx.executor();
    rig.until("the command", |_| {
        executor.advance_clock(Duration::from_millis(50));
        ran().is_some()
    });
    let sent: serde_json::Value = serde_json::from_str(&ran().unwrap()).unwrap();
    let root = rig.project().canonicalize().unwrap();
    let to = ide_lsp::path_to_uri_string(&root.join("sub dir/new.fk"));
    assert_eq!(sent["command"], "fake.form");
    assert_eq!(
        sent["formAnswers"],
        serde_json::json!([
            { "id": "style", "value": "camel" },
            { "id": "interface", "value": "io.Writer" },
            { "id": "to", "value": to },
            { "id": "name", "value": "fresh" },
        ])
    );
}

#[gpui_kit::test]
fn escape_on_a_question_runs_nothing(cx: &mut TestAppContext) {
    let (mut rig, _view) = asking(cx);
    chooser_open(&mut rig, "Naming");
    rig.cx.simulate_keystrokes("escape");
    for _ in 0..20 {
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.chooser().read(cx).is_open()));
    assert_eq!(rig.asked("workspace/executeCommand"), 0);
}
